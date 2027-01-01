//! The types an app sees. All are plain data, serde-serialisable (for a
//! Tauri bridge or a log), with IDs as lowercase hex strings.

pub use pooch_core::search::text::Piece;
use serde::{Deserialize, Serialize};

/// An error in plain words, with the one thing to do.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientError {
    /// Stable code (e.g. `invite.expired`, `not_found`).
    pub code: String,
    /// One plain sentence.
    pub message: String,
    /// What to do about it (may be empty).
    pub action: String,
}

impl std::fmt::Display for ClientError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ClientError {}

impl From<pooch_core::CoreError> for ClientError {
    fn from(e: pooch_core::CoreError) -> Self {
        ClientError {
            code: e.code(),
            message: e.to_string(),
            action: e.action().to_string(),
        }
    }
}

impl ClientError {
    pub(crate) fn closed() -> ClientError {
        ClientError {
            code: "client.closed".into(),
            message: "This community was closed in the app.".into(),
            action: "Open it again.".into(),
        }
    }

    pub(crate) fn new(code: &str, message: impl Into<String>, action: &str) -> ClientError {
        ClientError {
            code: code.into(),
            message: message.into(),
            action: action.into(),
        }
    }

    pub(crate) fn not_found(message: &str, action: &str) -> ClientError {
        ClientError {
            code: "not_found".into(),
            message: message.into(),
            action: action.into(),
        }
    }
}

/// A community this computer has a profile in.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommunityInfo {
    /// The community ID.
    pub id: String,
    /// Its name.
    pub name: String,
    /// True if this computer hosts it.
    pub hosted_here: bool,
    /// True if there is a member profile for you here.
    pub member_here: bool,
}

/// Someone, as a list or a message shows them.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Person {
    /// Their identity ID.
    pub id: String,
    /// What to show: "you", your nickname for them, the name they chose
    /// (with their key name after it if someone else's looks the same),
    /// or their key name.
    pub name: String,
    /// The name derived from their key, which nobody can choose:
    /// `member-3fa2c1`, `owner-…`, `agent-645e26 (helper)`.
    #[serde(default)]
    pub key_name: String,
    /// The same with a longer ID (`member-3fa2c19b04d7e6a1`): show this one
    /// where two people have to be told apart (spike 14). Commands take
    /// either.
    #[serde(default)]
    pub long_id: String,
    /// The badge made from their identity: show it next to the name
    /// everywhere, so two people with the same name look different.
    #[serde(default)]
    pub badge: Badge,
    /// An agent (show the agent badge).
    #[serde(default)]
    pub is_agent: bool,
}

/// A badge: a colour (`hue-0` … `hue-9`) and two emoji. It helps to tell
/// people apart; somebody determined can make one like another's.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Badge {
    /// Colour index, 0–9.
    pub hue: u8,
    /// The two emoji, one character each.
    pub emoji: String,
}

/// What a [`PeopleLine`] says.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PeopleWhat {
    /// Joined.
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
        /// The one before.
        from: Role,
        /// The new one.
        to: Role,
    },
    /// Was added to this channel.
    Added,
    /// Was taken out of this channel.
    TakenOut,
    /// The owner declared something void that had been done to them.
    DeclaredVoid {
        /// What it was; [`PeopleLine::signed_by`] says whose.
        was: Undone,
    },
}

/// What the owner declared void.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Undone {
    /// A ban.
    Ban,
    /// A removal.
    Removal,
    /// A lower role.
    Role,
}

/// Something that happened to somebody, for a quiet line between the
/// messages ([`crate::Community::people_lines`]). Not a message.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeopleLine {
    /// Unique among the lines.
    pub id: String,
    /// When (ms), by the clock of whoever signed it.
    pub ts: u64,
    /// What.
    pub what: PeopleWhat,
    /// To whom.
    pub who: Person,
    /// Who did it. For an agent that joined: who runs it. `None` for a
    /// person who joined, which they did themselves.
    pub by: Option<Person>,
    /// For [`PeopleWhat::DeclaredVoid`]: who had done what is void.
    #[serde(default)]
    pub signed_by: Option<Person>,
    /// The owner declared this void since: it happened, and doesn't count.
    #[serde(default)]
    pub void: bool,
}

/// You compared numbers with somebody (spike 14). Only this device knows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Check {
    /// They matched: show the mark. If not, warn.
    pub matched: bool,
    /// When (ms).
    pub ts: u64,
}

/// Why to be careful about somebody (spike 14). It depends on whom you
/// checked, so it is for your own screen only.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Caution {
    /// Why.
    pub kind: CautionKind,
    /// Whose name theirs looks like, as you see it (yours for
    /// [`CautionKind::LikeYou`]).
    #[serde(default)]
    pub name: Option<String>,
}

/// See [`Caution`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CautionKind {
    /// You compared numbers with them, and they weren't the same.
    Differs,
    /// Their name looks like that of somebody you checked.
    LikeChecked,
    /// Their name looks like yours.
    LikeYou,
    /// Their name looks like the owner's.
    LikeOwner,
    /// Their name looks like an admin's.
    LikeAdmin,
    /// Their name claims something only Pooch can say.
    Misleading,
}

/// Whether someone is around, as the community's server sees it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Presence {
    /// Connected and active.
    Online,
    /// Connected, but away from the keyboard a while.
    Idle,
    /// Not connected, appearing offline, or unknown (you're offline).
    #[default]
    Offline,
}

/// How one of your agents would treat a message (protocol-outline §11.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrustTag {
    /// From you, its owner, verified: it may act on it.
    OwnerVerified,
    /// From someone you let command it.
    DelegatedCommand,
    /// From someone you let ask it questions (answers only).
    DelegatedAsk,
    /// Everyone else: it won't take requests from them.
    Untrusted,
}

/// What one of your agents sees on a message.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentTrust {
    /// The agent.
    pub agent: Person,
    /// Its tag on the message.
    pub tag: TrustTag,
    /// The tag in words, as the agent is shown it (`owner (verified)`).
    pub words: String,
}

/// A role.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// The founder.
    Owner,
    /// Admin.
    Admin,
    /// Moderator.
    Mod,
    /// Member.
    Member,
    /// Removed from the community.
    Removed,
}

/// A member.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemberInfo {
    /// Who.
    pub person: Person,
    /// Their role.
    pub role: Role,
    /// An agent.
    pub is_agent: bool,
    /// The person who runs it (agents).
    pub agent_owner: Option<Person>,
    /// This is you.
    pub is_you: bool,
    /// The name everyone else sees for them (for you: what others call
    /// you, never "you"). Type it after `@` to mention them.
    pub handle: String,
    /// The name they chose here (people only; agents are named by their
    /// owner).
    #[serde(default)]
    pub profile_name: Option<String>,
    /// Their avatar: `hue:N` (a colour, 0–9) or an emoji.
    #[serde(default)]
    pub avatar: Option<String>,
    /// Your private nickname for them (only on this device).
    #[serde(default)]
    pub nickname: Option<String>,
    /// Somebody else here goes by a name that looks the same: show
    /// [`Person::long_id`] beside it. Nothing to worry about by itself;
    /// [`MemberInfo::caution`] says when there is.
    #[serde(default)]
    pub lookalike: bool,
    /// Whether you compared numbers with them, and how that went (spike 14).
    #[serde(default)]
    pub check: Option<Check>,
    /// You compared numbers and they matched, but they used their recovery
    /// code since, so it counts for nothing until you compare again (spike
    /// 17). `check` is empty then.
    #[serde(default)]
    pub check_changed: bool,
    /// Why to be careful about them, if there is a reason (spike 14).
    #[serde(default)]
    pub caution: Option<Caution>,
    /// One word of the name they chose has letters of several alphabets.
    #[serde(default)]
    pub mixed: bool,
    /// Whether they're around.
    #[serde(default)]
    pub presence: Presence,
    /// An agent its owner has paused.
    #[serde(default)]
    pub paused: bool,
    /// An agent an admin has muted.
    #[serde(default)]
    pub muted: bool,
    /// You may pause or resume this agent (you run it).
    #[serde(default)]
    pub can_pause: bool,
    /// You may mute or unmute this agent (you're an admin).
    #[serde(default)]
    pub can_mute: bool,
    /// Who lets this agent open files (agents only; spike 9). It needs
    /// both.
    #[serde(default)]
    pub files: Option<AgentFiles>,
    /// You may allow or forbid it (you run it, or you're an admin).
    #[serde(default)]
    pub can_set_files: bool,
    /// Banned, not just removed (spike 10): the role is
    /// [`Role::Removed`] either way.
    #[serde(default)]
    pub banned: bool,
    /// An agent that stopped because the person who runs it was removed or
    /// banned (spike 10).
    #[serde(default)]
    pub stopped: bool,
    /// What you may do about them (spike 10): offer these and nothing
    /// else. The server and everyone's app refuse the rest anyway.
    #[serde(default)]
    pub can: ModOffers,
}

/// What you may do about someone (spike 10). Never anything about yourself
/// or the community's own server.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModOffers {
    /// Remove them.
    pub remove: bool,
    /// Ban them.
    pub ban: bool,
    /// Lift their ban.
    pub unban: bool,
    /// The other roles you could give them.
    pub roles: Vec<Role>,
}

/// How far back to delete a banned person's messages (spike 10).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeleteWindow {
    /// The last hour.
    Hour,
    /// The last 24 hours.
    Day,
    /// The last 7 days.
    Week,
    /// All of them.
    All,
}

/// A banned person (spike 10).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BannedPerson {
    /// Who, as they last were.
    pub member: MemberInfo,
    /// Who banned them.
    pub by: Option<Person>,
    /// When, by that person's clock (ms).
    pub ts: Option<u64>,
}

/// People who removed or banned each other while disconnected (spike 10):
/// all of them are ordinary members until the owner decides about each.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Review {
    /// The people it is about.
    pub people: Vec<ReviewPerson>,
    /// What happened, in plain words.
    pub text: String,
    /// You're the owner: show the choices.
    pub you_decide: bool,
}

/// One person a [`Review`] is about.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewPerson {
    /// Who.
    pub person: Person,
    /// Who removed or banned them.
    pub by: Vec<Person>,
    /// It was a ban (else a removal): what upholding it does.
    pub ban: bool,
}

/// One line of the moderation log (spike 10): `by`, `action`, `target`,
/// `detail`, in that order, make a sentence.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModLogEntry {
    /// The signed entry it comes from.
    pub id: String,
    /// When, by the actor's clock (ms).
    pub ts: u64,
    /// Who did it.
    pub by: Person,
    /// What: "removed", "deleted 3 messages by", ….
    pub action: String,
    /// To whom.
    pub target: Person,
    /// The rest, maybe empty: "in #general".
    pub detail: String,
}

/// Where turning off the open invite links stands (spike 10).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum LinksOff {
    /// Not asked for.
    None,
    /// The community's server hasn't answered yet (it will when you're
    /// connected).
    Waiting,
    /// Done.
    Done {
        /// How many links were open.
        count: u32,
    },
    /// Refused.
    Refused {
        /// Why, in plain words.
        reason: String,
    },
}

/// Deleting a banned person's messages (spike 10).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CleanUp {
    /// Whose messages.
    pub who: Person,
    /// Deleted since Pooch opened.
    pub done: usize,
    /// Still to delete, as far as known.
    pub left: usize,
    /// Working, finished or stopped.
    pub state: CleanUpState,
}

/// See [`CleanUp`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CleanUpState {
    /// Under way (or waiting for a connection).
    Working,
    /// All deleted.
    Finished,
    /// Given up: the ban was lifted or waits for the owner, you stopped
    /// it, or you may no longer delete others' messages.
    Stopped,
}

/// How your time in a community ended (spike 10).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EndedHow {
    /// Removed: a new invite lets you back in.
    Removed,
    /// Banned.
    Banned,
    /// This is an agent, and the person who runs it is gone.
    AgentStopped,
    /// This device isn't on the person's account any more: another device
    /// removed it (spike 15). They may still be a member, with their other
    /// devices, and their recovery code brings this one back.
    DeviceRemoved,
    /// The person's recovery code was used on another device (spike 17), so
    /// this one isn't on the account any more, and that code is worth
    /// nothing now.
    Recovered,
}

/// One of your own devices in a community (spike 15).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceInfo {
    /// Its key, as hex digits.
    pub key: String,
    /// Short and unique among your devices: `device-3fa2c1`.
    pub id: String,
    /// What it is called, if this device knows. Others never see it.
    pub name: Option<String>,
    /// The one you're using.
    pub this_one: bool,
    /// When it was added, in ms since 1970 by the clock of the device that
    /// added it. `None` for your first device.
    pub added_ts: Option<u64>,
    /// The ID of the device that added it, if you still have that one.
    pub added_by: Option<String>,
    /// When this device learned of it (ms), if the time above is more than
    /// a day away from that: that clock may be wrong, or lie (spike 16).
    #[serde(default)]
    pub learned_ts: Option<u64>,
    /// When your recovery code put it on your account (spike 17), if it
    /// did.
    #[serde(default)]
    pub recovered_ts: Option<u64>,
    /// You haven't answered yet that it was added (spike 16).
    #[serde(default)]
    pub new: bool,
    /// You removed it here, and the community hasn't let go of it yet
    /// (spike 17). Until then it is still on your account, and nothing you
    /// write goes out.
    #[serde(default)]
    pub leaving: bool,
}

/// A device that is named in [`DeviceNews`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceRef {
    /// `device-3fa2c1`.
    pub id: String,
    /// What it is called, if this device knows.
    pub name: Option<String>,
    /// It is one of your devices now.
    pub yours: bool,
    /// It is the one you're using.
    pub this_one: bool,
}

/// What happened to one of your devices.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeviceChange {
    /// It was added.
    Added,
    /// It was removed.
    Removed,
    /// It was added, and is out again already.
    AddedAndRemoved,
}

/// One change to your devices that you haven't answered (spike 16).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceNewsItem {
    /// Which device.
    pub device: DeviceRef,
    /// What happened to it.
    pub what: DeviceChange,
    /// The device that added it.
    pub added_by: Option<DeviceRef>,
    /// The device that removed it. `None` if nobody did, and it is out
    /// because the device that added it was removed at that moment.
    pub removed_by: Option<DeviceRef>,
    /// When, in ms since 1970. By the clock of the device that did it, or
    /// if `claimed_ts` is there, when this device learned of it.
    pub ts: u64,
    /// What the clock of the device that did it said, if that is more than
    /// a day away from when this device learned of it.
    pub claimed_ts: Option<u64>,
    /// Your recovery code did it, not one of your devices (spike 17).
    #[serde(default)]
    pub by_code: bool,
    /// What Pooch had told you before was lost, so this may be old news.
    pub again: bool,
}

/// What happened to your devices in a community and you haven't answered
/// (spike 16). Only this device knows, and nobody else is told.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceNews {
    /// The first [`crate::NEWS_SHOWN`], oldest first.
    pub items: Vec<DeviceNewsItem>,
    /// How many devices were added, all told.
    pub added: usize,
    /// How many were removed.
    pub removed: usize,
    /// How many were added and are out again.
    pub added_and_removed: usize,
    /// Give this back to [`crate::Community::answer_device_news`]: the
    /// answer covers these changes and none that come later.
    pub until: u64,
}

/// Who lets an agent open the files people send (spike 9).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentFiles {
    /// The person who runs it does.
    pub owner: bool,
    /// The community's admins do.
    pub admins: bool,
}

/// A file on a message (spike 9). The key stays inside Pooch: ask for the
/// content with [`crate::Community::picture`] or
/// [`crate::Community::save_file`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileInfo {
    /// Its number in the message, from 0.
    pub index: usize,
    /// Its ID, as [`Event::File`] names it.
    pub id: String,
    /// Its name, made safe to show.
    pub name: String,
    /// The extension that decides what a computer does with it, if any:
    /// show it apart from the name (`photo.jpg.exe` is an `exe`).
    pub extension: Option<String>,
    /// What it is, in a few words ("Picture", "PDF").
    pub kind: String,
    /// Bytes.
    pub size: u64,
    /// The size in words ("1.4 MB").
    pub size_words: String,
    /// A picture Pooch can show. (The sender's word: Pooch checks the
    /// content before it hands out any picture.)
    pub picture: bool,
    /// The picture's width and height.
    pub dims: Option<(u32, u32)>,
    /// The sender's description of it.
    pub alt: Option<String>,
    /// The preview's width and height, if there is one.
    pub preview: Option<(u32, u32)>,
    /// All of it is on this device.
    pub here: bool,
}

/// How far a file is on its way (spike 9).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileProgress {
    /// Bytes done.
    pub done: u64,
    /// Bytes in all (0 while unknown).
    pub total: u64,
    /// All of it arrived.
    pub complete: bool,
    /// It stopped, and why.
    pub failed: Option<String>,
}

/// A file on this computer, to attach to a message (spike 9).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NewFile {
    /// Where it is.
    pub path: std::path::PathBuf,
    /// What to call it.
    pub name: String,
    /// Send the exact bytes, hidden details and all.
    pub keep_original: bool,
    /// A description of a picture.
    pub alt: Option<String>,
}

/// What Pooch finds when a file is attached, before it is sent (spike 9).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileCheck {
    /// Its name, made safe.
    pub name: String,
    /// What it is, in a few words.
    pub kind: String,
    /// Bytes.
    pub size: u64,
    /// The size in words.
    pub size_words: String,
    /// A picture Pooch can show.
    pub picture: bool,
    /// Pooch removes hidden details from it, unless told to keep the
    /// original: offer that choice.
    pub cleanable: bool,
    /// Show this before it is sent: it may hold details Pooch can't
    /// remove.
    pub warning: Option<String>,
    /// The preview: a small JPEG or PNG made on this device.
    #[serde(skip)]
    pub preview: Option<Vec<u8>>,
}

/// Which of a file's two versions (spike 9).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileVersion {
    /// All of it.
    Full,
    /// The small preview.
    Preview,
}

/// A checked picture, ready to show (spike 9).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Picture {
    /// Its type, from its content: `image/jpeg`, `image/png`, `image/gif`
    /// or `image/webp`, nothing else.
    pub mime: &'static str,
    /// The bytes.
    pub bytes: Vec<u8>,
}

/// A community's limits on files, as its host sets them (spike 9).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileLimits {
    /// Largest single file, in bytes.
    pub max_file: u64,
    /// Storage for all files together, in bytes.
    pub max_total: u64,
}

/// What kind of conversation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChannelKind {
    /// Every member can read it.
    Open,
    /// The listed members, and whoever runs the server.
    Restricted,
    /// A DM or group DM.
    Dm,
    /// A thread on a message, maybe a task.
    Thread,
}

/// A channel, DM or thread.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChannelInfo {
    /// Its ID: pass it back to load or post.
    pub id: String,
    /// What it is.
    pub kind: ChannelKind,
    /// `#name`, or for a DM the other people (`@member-3fa2c1`).
    pub label: String,
    /// The channel's name (empty for a DM).
    pub name: String,
    /// The topic.
    pub topic: String,
    /// Who's in it (restricted channels and DMs; empty for open ones). A
    /// thread has its channel's people.
    pub members: Vec<Person>,
    /// For a thread: the channel or DM it is in (spike 12).
    #[serde(default)]
    pub parent: Option<String>,
    /// This device's keys for it are current: posts go out right away.
    pub keys_ready: bool,
    /// You may change its topic, rename it and open or restrict it
    /// (admins; channels only).
    #[serde(default)]
    pub can_manage: bool,
    /// You may delete other people's messages here (moderators and up;
    /// never in a DM; spike 10).
    #[serde(default)]
    pub can_moderate: bool,
    /// For a private conversation between people: what there is to say about
    /// it. A DM without this has an agent in it: its owner can read along,
    /// and members can see that it exists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub private: Option<PrivateInfo>,
}

/// What there is to say about a private conversation, in plain words.
/// Nothing, if all is well.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrivateInfo {
    /// Why nothing can be written here now.
    pub cant_write: Option<String>,
    /// Who gets nothing, or gets it later.
    pub notes: Vec<String>,
    /// So many messages never came here. [`PrivateDo::Read`] once it was
    /// read.
    pub missing: Option<String>,
}

/// Where one of your private messages stands, or your change to it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Standing {
    /// On its way.
    Sending {
        /// What it waits for. Empty: nothing, it is just going out.
        waiting: String,
    },
    /// The community's server has it for everybody.
    Sent,
    /// Gave up.
    NotSent {
        /// Why, in plain words.
        reason: String,
    },
}

/// What a private message has that others don't.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrivateMark {
    /// Its author took it back. (Otherwise, if it is deleted, it was deleted
    /// on this device only.)
    pub taken_back: bool,
    /// When it came to this device (ms): what is unread goes by this.
    pub arrived: u64,
    /// Where it stands. `None` if this device didn't write it.
    pub state: Option<Standing>,
    /// Something this device did to it isn't with everybody yet.
    pub change: Option<Standing>,
    /// Instead of the text, or under it: why it isn't all there.
    pub note: Option<String>,
    /// Somebody isn't honest: show it.
    pub warning: Option<String>,
    /// More, for whoever asks.
    pub details: Vec<String>,
}

/// What happened to private messages that isn't in any conversation.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrivateNotes {
    /// What was lost, one line each. [`PrivateDo::Read`] once it was read.
    pub lines: Vec<String>,
    /// They can't be opened on this device at all.
    pub trouble: Option<PrivateProblem>,
}

/// Why the private messages on this device can't be opened.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrivateProblem {
    /// What is wrong.
    pub message: String,
    /// What to do about it.
    pub action: String,
    /// [`PrivateDo::StartAnew`] is possible.
    pub can_start_anew: bool,
}

/// What deleting a private message on this device only would mean.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeleteHere {
    /// Nobody has it, and nobody gets it.
    NeverSent,
    /// It, or a change to it, may still reach others.
    OnItsWay,
    /// Only your own other devices may still get it.
    OnItsWayToYours,
    /// Whoever has it keeps it.
    OnlyHere,
}

/// Something that only private conversations have.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "do", rename_all = "snake_case")]
pub enum PrivateDo {
    /// Deletes a message on this device only ([`DeleteHere`]).
    DeleteHere {
        /// The conversation.
        channel: String,
        /// The message.
        message: String,
    },
    /// Sends a message, or your change to it, again.
    Retry {
        /// The conversation.
        channel: String,
        /// The message.
        message: String,
    },
    /// Throws away your change to a message that couldn't be sent.
    DropChange {
        /// The conversation.
        channel: String,
        /// The message.
        message: String,
    },
    /// You have read what was lost: in a conversation, or in general.
    Read {
        /// The conversation.
        channel: Option<String>,
    },
    /// Puts the damaged files aside and goes on with what can still be read.
    StartAnew,
}

/// A reaction on a message.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reaction {
    /// The emoji.
    pub emoji: String,
    /// Who reacted.
    pub by: Vec<Person>,
    /// You're one of them.
    pub mine: bool,
}

/// A thread hanging off a message, by ID and title.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadRef {
    /// The thread's ID (load it like a channel).
    pub id: String,
    /// Its title.
    pub title: String,
}

/// A thread as a list or a message shows it (spike 12). It is a task if it
/// has [`ThreadInfo::task`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadInfo {
    /// Its ID: load it and post in it like a channel.
    pub id: String,
    /// The channel or DM it is in.
    pub channel: String,
    /// The message it was started on.
    pub root: MessageRef,
    /// Its title.
    pub title: String,
    /// Who started it.
    pub by: Person,
    /// When, by their clock (ms).
    pub ts: u64,
    /// Its task, if someone made it one.
    pub task: Option<TaskInfo>,
    /// How many messages are in it.
    pub replies: usize,
    /// Who wrote the last one.
    pub last_by: Option<Person>,
    /// When (ms).
    pub last_ts: Option<u64>,
    /// When something last happened in it, changes to its task included.
    pub active_ts: u64,
    /// When someone else last wrote in it: unread if you last looked
    /// before that.
    pub others_ts: Option<u64>,
    /// When someone else last mentioned you in it.
    pub mention_ts: Option<u64>,
    /// You started it or wrote in it, from any of your devices: replies in
    /// it are for you (spike 13).
    #[serde(default)]
    pub joined: bool,
    /// It is yours and hasn't been sent yet.
    pub waiting: bool,
    /// The ID it went by before it was sent, if that was since this
    /// community was opened: it is the same thread.
    pub was: Option<String>,
}

/// A task's fields.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskInfo {
    /// "open", "in progress", "blocked" or "done".
    pub status: String,
    /// Who it's assigned to.
    pub assignee: Option<Person>,
    /// Who assigned it, once that is sent (spike 13).
    #[serde(default)]
    pub assigned_by: Option<Box<Person>>,
    /// When, by their clock (ms).
    #[serde(default)]
    pub assigned_ts: Option<u64>,
    /// The day it's due, as `2027-01-05` (spike 12). A day, not a moment:
    /// take the three numbers as they are and never apply a time zone.
    #[serde(default)]
    pub due: Option<String>,
    /// When it last changed (ms).
    #[serde(default)]
    pub changed_ts: u64,
    /// Some of it is a change of yours that hasn't been sent yet.
    #[serde(default)]
    pub waiting: bool,
}

/// One change to a task (spike 12): only what it set is there.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskChangeInfo {
    /// The signed entry it comes from.
    pub id: String,
    /// Who made it.
    pub by: Person,
    /// When, by their clock (ms).
    pub ts: u64,
    /// It made the thread a task.
    pub first: bool,
    /// The new status, as in [`TaskInfo::status`].
    pub status: Option<String>,
    /// The new assignee.
    pub assigned: Option<Assigned>,
    /// The new due date.
    pub due: Option<DueSet>,
}

/// Who a change gave a task to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Assigned {
    /// `None`: to nobody.
    pub to: Option<Person>,
}

/// The due date a change set.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DueSet {
    /// As in [`TaskInfo::due`]; `None`: no due date any more.
    pub day: Option<String>,
}

/// What to change about a task. What is `None` stays as it is.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TaskUpdate {
    /// "open", "in progress", "blocked" or "done". Any of them makes a
    /// plain thread a task.
    pub status: Option<String>,
    /// A member (ID or name), or "nobody".
    pub assignee: Option<String>,
    /// A day like `2027-01-05`, or "none".
    pub due: Option<String>,
}

/// A thread that was just started.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StartedThread {
    /// The thread: open it right away, also offline.
    pub thread: ThreadInfo,
    /// The last thing it put in the outbox.
    pub entry: OutboxEntry,
}

/// A message, with edits, reactions and links resolved.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageItem {
    /// The message ID.
    pub id: String,
    /// The author.
    pub author: Person,
    /// When it was sent, i.e. sealed and signed (ms since 1970, the
    /// author's clock). A post queued offline carries its send time.
    pub ts: u64,
    /// The text, after the latest edit (empty if deleted).
    pub text: String,
    /// Edited at least once.
    pub edited: bool,
    /// Deleted.
    pub deleted: bool,
    /// Deleted by someone else, a moderator or above: who (spike 10).
    /// `None` if the author deleted it.
    #[serde(default)]
    pub removed_by: Option<Person>,
    /// Written concurrently with the author's removal (show collapsed).
    pub flagged: bool,
    /// Spike 8: its author was stopped or removed around when it came in,
    /// and the community's servers haven't yet stated whether they saw it
    /// before or after that. Show it subtly as pending; it either stays
    /// (and the flag clears) or disappears. Not the outbox's "pending",
    /// which is your own unsent post.
    #[serde(default)]
    pub pending: bool,
    /// The message it replies to.
    pub reply_to: Option<String>,
    /// People it mentions.
    pub mentions: Vec<Person>,
    /// It mentions you.
    pub mentions_you: bool,
    /// Reactions.
    pub reactions: Vec<Reaction>,
    /// The threads started on it, oldest first (two people can each start
    /// one).
    #[serde(default)]
    pub threads: Vec<ThreadRef>,
    /// You wrote it.
    pub mine: bool,
    /// How each of your agents that can read here would treat it.
    #[serde(default)]
    pub trust: Vec<AgentTrust>,
    /// Its files (spike 9).
    #[serde(default)]
    pub files: Vec<FileInfo>,
    /// It has files that can't be opened yet: why, in plain words. `files`
    /// is empty then.
    #[serde(default)]
    pub files_note: Option<String>,
    /// In a private conversation: what only those have.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub private: Option<PrivateMark>,
}

/// Where an approval request stands.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ApprovalStatus {
    /// Waiting for an answer.
    Pending,
    /// Approved.
    Approved {
        /// Who approved.
        by: Person,
    },
    /// Denied.
    Denied {
        /// Who denied.
        by: Person,
    },
    /// Nobody answered in time.
    Expired,
}

/// An agent asking for approval before it does something.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalInfo {
    /// The request's ID (pass it back to answer).
    pub id: String,
    /// The agent asking.
    pub agent: Person,
    /// What it wants to do, in its words.
    pub summary: String,
    /// The hash of the exact action. An approval is for the action with this
    /// hash; an agent that doesn't ask isn't stopped by it.
    pub action_hash: String,
    /// Who may answer.
    pub approvers: Vec<Person>,
    /// Admins may answer too.
    pub admins_too: bool,
    /// When it was asked (ms).
    pub ts: u64,
    /// When it expires (ms).
    pub expires_at: u64,
    /// Where it stands.
    pub status: ApprovalStatus,
    /// You may answer it now (show the Approve and Deny buttons).
    pub you_can_answer: bool,
}

/// What a queued item is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutboxKind {
    /// A message (maybe a reply).
    Message,
    /// An edit.
    Edit,
    /// A delete.
    Delete,
    /// A reaction.
    Reaction,
    /// A task change.
    Task,
    /// A new thread (spike 12).
    Thread,
    /// An approval request or answer.
    Approval,
    /// Something else.
    Other,
}

/// Where a queued item stands.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum OutboxStatus {
    /// "Sending…": waiting, with the reason in plain words.
    Sending {
        /// Why it's waiting.
        waiting: String,
    },
    /// Sent from this device; the community hasn't confirmed it yet.
    Sent {
        /// The message ID it became.
        message_id: String,
    },
    /// Confirmed by the community; it left the outbox.
    Delivered {
        /// The message ID.
        message_id: String,
    },
    /// Gave up: retry or discard.
    NotSent {
        /// Why, in plain words.
        reason: String,
    },
    /// Discarded.
    Discarded,
}

/// A message, edit, reaction or task change in the outbox.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutboxEntry {
    /// Item number (pass to retry or discard, or to reply to or react to
    /// a message that isn't sent yet).
    pub item: u64,
    /// The channel, DM or thread.
    pub channel: String,
    /// What it is.
    pub kind: OutboxKind,
    /// The text, for a message or edit; the emoji, for a reaction; the
    /// title, for a thread.
    pub text: Option<String>,
    /// The message it changes (edit, delete, reaction), replies to (a
    /// message) or hangs on (a thread): a sent one by ID, or one still
    /// queued here.
    pub target: Option<MessageRef>,
    /// For a thread being started: the ID it goes by until it is sent
    /// (spike 12). Load it and post in it as usual.
    #[serde(default)]
    pub thread: Option<String>,
    /// For a reaction: `true` adds it, `false` takes it away.
    pub reaction_on: Option<bool>,
    /// When it was queued (ms).
    pub queued_at: u64,
    /// Where it stands.
    pub status: OutboxStatus,
    /// A message's files (spike 9).
    #[serde(default)]
    pub files: Vec<FileInfo>,
    /// How far their upload is. The message goes out when it's complete.
    #[serde(default)]
    pub upload: Option<FileProgress>,
}

/// A new message to post.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewMessage {
    /// The text.
    pub text: String,
    /// The message it replies to.
    #[serde(default)]
    pub reply_to: Option<MessageRef>,
    /// Members it mentions, by ID (or ID start, or name as
    /// [`crate::Community::members`] shows it).
    #[serde(default)]
    pub mentions: Vec<String>,
}

/// How people reach a community hosted on this computer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReachCase {
    /// Only this computer can connect (test mode).
    ThisComputer,
    /// This computer has a public address.
    Internet,
    /// The router opened the ports.
    RouterOpened,
    /// The router opened one port but not the other.
    RouterPartly,
    /// The internet provider puts another router in front.
    DoubleNat,
    /// Through a member's backup server.
    BackupServer,
    /// Only people on the same network.
    SameNetworkOnly,
}

/// Where a hosted community stands, in plain words.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostReach {
    /// Which case.
    pub case: ReachCase,
    /// One plain sentence.
    pub summary: String,
    /// People outside this network can probably join.
    pub outside_can_join: bool,
}

/// A hosted community's live state.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostStatus {
    /// IDs of members connected to this host right now.
    pub online: Vec<String>,
    /// Invite links still open.
    pub open_invites: usize,
    /// The limits on files (spike 9).
    pub file_limits: FileLimits,
    /// Bytes files take now.
    pub files_used: u64,
}

/// A page of a channel's messages, oldest first.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessagePage {
    /// The channel.
    pub channel: ChannelInfo,
    /// The messages.
    pub messages: Vec<MessageItem>,
    /// Older messages exist: ask again with `before` = the first ID here.
    pub more_before: bool,
    /// Newer messages exist than the last one here (spike 11).
    #[serde(default)]
    pub more_after: bool,
    /// Messages this device can't open (no keys for them).
    pub hidden: usize,
    /// Your posts here that are still in the outbox (only with the
    /// newest messages).
    pub pending: Vec<OutboxEntry>,
    /// For a thread: what a list shows of it, its task included
    /// (spike 12).
    #[serde(default)]
    pub thread: Option<ThreadInfo>,
    /// For a thread: the message it was started on. `None` if this device
    /// can't read it.
    #[serde(default)]
    pub root: Option<MessageItem>,
    /// For a task: who changed what, oldest first (show them as quiet
    /// lines by time).
    #[serde(default)]
    pub changes: Vec<TaskChangeInfo>,
    /// Agents' approval requests here, oldest first (show them inline by
    /// time; only answerable ones get buttons).
    #[serde(default)]
    pub approvals: Vec<ApprovalInfo>,
}

/// A reference to a message: a sent one by ID, or one still in your
/// outbox by item number.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageRef {
    /// A message ID (or 8+ characters of one).
    Id(String),
    /// An outbox item.
    Pending(u64),
}

/// The connection to the community.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ConnectionStatus {
    /// Not connected (it keeps trying).
    Offline {
        /// This computer has no network at all, going by its own routes.
        /// Otherwise the community's server doesn't answer, and why can't
        /// be known from here.
        #[serde(default)]
        no_network: bool,
    },
    /// Working offline by choice.
    WorkingOffline,
    /// Connecting and signing in.
    Connecting,
    /// Connected.
    Online,
    /// The community turned this device away.
    Refused {
        /// Why, in plain words.
        message: String,
    },
    /// You were removed or banned (spike 10). Not a fault: Pooch has
    /// stopped connecting, and what is on this device stays readable.
    Ended {
        /// Which.
        how: EndedHow,
        /// What to say.
        message: String,
    },
}

/// How serious a doctor finding is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    /// Fine.
    Ok,
    /// Worth knowing.
    Note,
    /// Something doesn't work.
    Problem,
}

/// What kind of thing a finding asks you to do (spike 7): an app phrases
/// it in its own terms; [`DoctorFinding::action`] keeps the command
/// line's words.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionKind {
    /// Nothing to do.
    #[default]
    None,
    /// The doctor's safe repair fixes it (a "Fix it" button).
    RunFix,
    /// Start a community or join one.
    StartOrJoin,
    /// The data folder can't be written: check its owner and the disk.
    CheckDataFolder,
    /// Restore the folder from a backup, or join the community again.
    RestoreOrRejoin,
    /// Link this device again from another of yours, or restore a backup.
    RelinkDevice,
    /// Turn on automatic date and time.
    SetClock,
    /// Check you're online and the host's computer is on and running.
    CheckHostOnline,
    /// Started in test mode: start a new community without it.
    LeaveTestMode,
    /// It should work; if someone can't join, they check on their side.
    AskJoinerToCheck,
    /// Ask a member with a server to run a backup server.
    UseBackupServer,
    /// Turn on UPnP in the router, or use a backup server.
    EnableRouterMapping,
    /// It repairs itself.
    SelfRepairs,
    /// Ask the community's owner to let this device back in.
    AskOwner,
    /// Close the other Pooch window or program using this profile.
    CloseOtherApp,
    /// Delete messages with large files, or allow more storage (spike 9).
    MakeRoomForFiles,
}

/// A `pooch doctor` finding.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DoctorFinding {
    /// Stable code.
    pub code: String,
    /// How serious.
    pub level: Level,
    /// One plain sentence.
    pub message: String,
    /// The one thing to do, in command-line words.
    pub action: Option<String>,
    /// What kind of thing that is, for an app to phrase.
    #[serde(default)]
    pub action_kind: ActionKind,
}

/// Something that happened. Subscribe with
/// [`crate::Community::subscribe`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    /// What happened to private messages that isn't in any conversation.
    PrivateNotes {
        /// All of it.
        notes: PrivateNotes,
    },
    /// Something about private conversations is different: load again what
    /// is on the screen.
    PrivateChanged {
        /// Which ones.
        channels: Vec<String>,
    },
    /// A new message (yours, once sent, or someone else's).
    Message {
        /// Where.
        channel: String,
        /// The message.
        message: MessageItem,
    },
    /// A message was edited or deleted.
    Edited {
        /// Where.
        channel: String,
        /// The message as it now reads.
        message: MessageItem,
    },
    /// Reactions on a message changed.
    Reaction {
        /// Where.
        channel: String,
        /// The message with its reactions.
        message: MessageItem,
    },
    /// A thread was started, got a message, or its task changed (spike 12).
    /// It also comes when a change of yours that was waiting goes out.
    Thread {
        /// The thread as it now is.
        thread: ThreadInfo,
    },
    /// Someone changed a task: a line for its thread (spike 12).
    TaskChange {
        /// The thread's ID.
        thread: String,
        /// What changed.
        change: TaskChangeInfo,
    },
    /// Messages that were hidden can now be read (keys arrived): reload.
    Unlocked {
        /// Where.
        channel: String,
    },
    /// Someone joined, changed role or name, was removed, or an agent was
    /// approved. Also sent for anyone who became a lookalike, or stopped
    /// being one, because of someone else's change.
    MemberChanged {
        /// The member as they now are.
        member: MemberInfo,
    },
    /// A channel or DM was created, renamed or had its members changed,
    /// and you can see it.
    ChannelChanged {
        /// The channel as it now is.
        channel: ChannelInfo,
    },
    /// You can no longer see a channel (removed from it).
    ChannelGone {
        /// Its ID.
        channel: String,
    },
    /// An outbox item changed state.
    Outbox {
        /// The item.
        item: OutboxEntry,
    },
    /// The connection changed.
    Connection {
        /// The new state.
        status: ConnectionStatus,
    },
    /// Everything the server had for this device when it connected is here
    /// (spike 13). It comes once after each time it connects, after the
    /// events about what was missed: what comes later is new.
    CaughtUp,
    /// A device was added to your account here or removed from it (spike
    /// 16), by another device of yours. Told once per change; the news stay
    /// until they are answered.
    DeviceNews {
        /// Everything you haven't answered.
        news: DeviceNews,
    },
    /// Something `pooch doctor` would flag.
    DoctorWarning {
        /// The finding.
        finding: DoctorFinding,
    },
    /// Who's around changed. Everyone not listed is offline.
    Presence {
        /// Members online or idle (yourself included, unless you appear
        /// offline).
        here: Vec<MemberPresence>,
    },
    /// An agent asked for approval, or a request was answered.
    Approval {
        /// Where.
        channel: String,
        /// The request as it now stands.
        approval: ApprovalInfo,
    },
    /// A download moved on, finished or failed (spike 9). Uploads show in
    /// [`Event::Outbox`].
    File {
        /// The file, as [`FileInfo::id`] names it.
        id: String,
        /// How far it is.
        progress: FileProgress,
    },
    /// What waits for the owner's decision changed (spike 10).
    Reviews {
        /// All of it as it now stands.
        reviews: Vec<Review>,
    },
    /// The server answered the request to turn off open invite links
    /// (spike 10).
    LinksOff {
        /// How it went.
        links: LinksOff,
    },
    /// Deleting a banned person's messages moved on, finished or stopped
    /// (spike 10).
    CleanUp {
        /// How far it is.
        clean_up: CleanUp,
    },
    /// Where you stand with your recovery code changed (spike 17): you
    /// saved it, the community heard of that, or it took a new one or
    /// didn't.
    Code {
        /// How it is now. Never the code itself.
        code: crate::code_info::CodeInfo,
    },
}

/// What to search for (spike 11). Everything has to match.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SearchQuery {
    /// Words, "phrases in quotes", and the filters `from:ana`,
    /// `in:general` and `has:file`.
    pub text: String,
    /// Only by one of these people: IDs, or names as after `from:`.
    pub from: Vec<String>,
    /// Only in one of these channels or DMs: IDs, or names as after `in:`.
    pub channels: Vec<String>,
    /// Only messages with a file.
    pub files: bool,
    /// Where the last page ended ([`SearchPage::next`]).
    pub before: Option<SearchPlace>,
    /// The most results to return.
    pub limit: usize,
}

/// A place in search results, which are ordered newest first.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchPlace {
    /// The last result's time.
    pub ts: u64,
    /// The last result's message ID.
    pub id: String,
}

/// A channel, DM or thread by ID and name.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchChannel {
    /// Its ID.
    pub id: String,
    /// `#general`, `@ana`, or `Fix the sink in #general` for a thread.
    pub label: String,
    /// For a thread: the channel or DM it is in (spike 12).
    #[serde(default)]
    pub parent: Option<String>,
}

/// Why something is for you (spike 13).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ForYouKind {
    /// Someone mentioned you.
    Mention,
    /// Someone wrote in a thread you started or wrote in.
    Reply,
    /// Someone gave you the task, and you still have it.
    Task,
    /// An agent waits for your answer.
    Approval,
}

/// Something for you (spike 13), from
/// [`Community::for_you`](crate::Community::for_you).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForYou {
    /// Why.
    pub kind: ForYouKind,
    /// Where: the label is the channel's, also for a thread in it.
    pub channel: SearchChannel,
    /// The message; none for a task or a request.
    pub message: Option<String>,
    /// Who wrote, gave or asked it.
    pub by: Person,
    /// When, by their clock (ms).
    pub ts: u64,
    /// What they wrote, the task's title, or what the agent asks.
    pub text: String,
}

/// A message that was found.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchHit {
    /// Message ID.
    pub id: String,
    /// Where it is: open this channel and go to `id`
    /// ([`Community::messages_around`](crate::Community::messages_around)).
    pub channel: SearchChannel,
    /// Who wrote it.
    pub author: Person,
    /// When, by their clock (ms).
    pub ts: u64,
    /// Its text, shortened around the first match, in pieces.
    pub text: Vec<Piece>,
    /// The names of its files, in pieces.
    pub files: Vec<Vec<Piece>>,
    /// Edited (`text` is the current text).
    pub edited: bool,
    /// Folded away, as in the channel: `text` and `files` are empty.
    pub flagged: bool,
    /// Not confirmed yet.
    pub pending: bool,
}

/// One of the three filters.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SearchFilterKind {
    /// `from:`
    From,
    /// `in:`
    In,
    /// `has:file`
    HasFile,
}

/// A filter that was typed, and what it means here.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchFilter {
    /// Which.
    pub kind: SearchFilterKind,
    /// What was typed after the colon.
    pub value: String,
    /// The search text without it.
    pub rest: String,
    /// It means exactly one thing. If not, nothing was searched: ask which
    /// of `people` or `channels` is meant (none: nobody has that name).
    pub clear: bool,
    /// Who it could be.
    pub people: Vec<Person>,
    /// Which channels it could be.
    pub channels: Vec<SearchChannel>,
}

/// A page of search results.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchPage {
    /// Newest first.
    pub hits: Vec<SearchHit>,
    /// How many messages match in all.
    pub found: usize,
    /// Where to go on, if there is more.
    pub next: Option<SearchPlace>,
    /// Messages here that this device can't read, where this search looked.
    pub unreadable: usize,
    /// Some messages haven't reached this device yet.
    pub missing: bool,
    /// The typed filters.
    pub filters: Vec<SearchFilter>,
    /// False if there was nothing to look for, or a filter isn't clear.
    pub searched: bool,
}

/// Files kept on this device, so that they needn't be downloaded again
/// (spike 11).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeptFiles {
    /// Bytes they take.
    pub used: u64,
    /// The most they may take. Those not opened for longest go first.
    pub limit: u64,
}

/// One member's presence.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemberPresence {
    /// Their identity ID.
    pub id: String,
    /// Online or idle.
    pub presence: Presence,
}
