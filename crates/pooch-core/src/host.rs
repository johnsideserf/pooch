//! The community server, sans-IO.
//!
//! [`HostCore`] wraps the server's `SyncNode` with the control channel
//! (see [`crate::control`]): a peer is challenged on connect, and its sync
//! frames reach the node only after it joined with an invite or signed in
//! as a known device. Everything the node stores is written to the
//! profile's log **before** any output is handed back, so the host never
//! announces an entry it could lose in a crash.
//!
//! Spike 4: the host runs a group engine like any member (it is the
//! primary sequencer and, in default mode, a member of every non-DM
//! group). A join carries the joiner's KeyPackage entry; the host stores
//! it after the `member_add`, commits and orders the add at once, and
//! returns the MLS Welcome in the control `Welcome` when it fits.
//!
//! Spike 7: the host relays presence (see [`crate::control`]) to
//! authenticated current members only, from memory.
//!
//! Spike 9: the host stores and serves encrypted files (see
//! [`crate::files`]).
//!
//! Spike 10: the host closes the session of anyone who stops being a
//! member (and of their agents) as soon as it stores the removal, and
//! says why. An invite doesn't let in someone removed after it was made.
//!
//! Spike 15: the same for a device that was removed, while the person's
//! other devices stay connected.
//!
//! Spike 17: someone who proves a recovery code gets a report of what their
//! devices did and may hand in one entry, without being a device yet (see
//! [`crate::control`]). And no invite links before the owner saved theirs.
//! There is no limit on attempts, on purpose: 128 random bits can't be
//! guessed, and a limit would let anybody keep the rightful person out. An
//! attempt costs the server one signature check and one look through the
//! members, and ends the session if it fails.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use pooch_auth::{CommunityState, MembershipView, Reason};
use pooch_crypto::{Mac, PublicKey, SigAlg, Signature};
use pooch_invite::record::{InviteBook, Refusal};
use pooch_invite::{Invite, InviteId, InviteSecret, JoinTranscript, TransportDial};
use pooch_log::CommunityStore;
use pooch_sync::{NodeConfig, SyncNode};
use pooch_transport::{MAX_FRAME, PeerId, TransportEvent};
use pooch_wire::body::{Body, IdentityGenesis, MemberAdd, Role};
use pooch_wire::file::FileMsg;
use pooch_wire::{EntryId, IdentityId, Kind, SignedEntry};

use crate::control::{
    CH_CONTROL, CH_FILE, CH_SYNC, Control, Ended, LEVEL, PresenceStatus, REPORT_PART,
    device_auth_transcript, invite_transcript, is_removal, recover_transcript,
};
use crate::entries::{membership_entry, next_seq, now_ms, tie_entry};
use crate::error::CoreError;
use crate::files::FileLimits;
use crate::files::host::{Asker, HostFiles};
use crate::group::Groups;
use crate::mail::desk::{Desk, People, Who};
use crate::mail::{CH_MAIL, MailLimits, MailMsg};
use crate::profile::{Profile, parse_hash};
use crate::recovery::only_replaces;
use crate::report::{MAX_OTHERS, MAX_OWN, MAX_TIED, Report};
use crate::{Core, Out};

/// Ticks in an hour.
const HOUR: u64 = 72_000;
/// Ticks a refused session stays open so the refusal arrives.
const REFUSED_LINGER: u64 = 40;
/// Ticks an unauthenticated session may stay open.
const AUTH_TIMEOUT: u64 = 600;
/// Ticks (a minute) that somebody who proved a recovery code has for
/// reading the report and handing in the entry. Nothing they send makes it
/// longer: other devices of theirs are held back meanwhile.
const RECOVER_TIMEOUT: u64 = 1200;
/// Each tick somebody is held back counts this much against
/// [`HOLD_FULL`]...
const HOLD_COST: u64 = 3;
/// ...and each tick takes one away again. So after the first
/// [`RECOVER_TIMEOUT`] ticks, a hold lasts a third of the time at most, a
/// tick or two at a stretch.
const HOLD_FULL: u64 = RECOVER_TIMEOUT * (HOLD_COST - 1);

/// What somebody who is told that they are out can appeal with: decisions
/// that could void the one about them, or that those build on. Nothing about
/// who they are: no device, recovery code or name.
const CAN_APPEAL_WITH: [Kind; 13] = [
    Kind::BAN,
    Kind::UNBAN,
    Kind::MEMBER_REMOVE,
    Kind::ROLE_SET,
    Kind::CHANNEL_CREATE,
    Kind::CHANNEL_SET,
    Kind::CHANNEL_MEMBERS,
    Kind::DM_OPEN,
    Kind::SERVER_LIST,
    Kind::AGENT_CERT,
    Kind::AGENT_CAP,
    Kind::AGENT_PAUSE,
    Kind::AGENT_MUTE,
];

/// Loose ends of the membership history that a server leaves alone. If there
/// are more, it ties them together: everything that anybody signs
/// cites all of them, and so does its own statement of what it has. In an
/// honest community there are a few, as many as people who changed something
/// at the same moment or were offline.
const LOOSE_ENDS: usize = 32;
const _: () = assert!(LOOSE_ENDS < pooch_log::CITED);

/// The code used was used or replaced already.
const USED_CODE: (&str, &str) = (
    "recovery.used",
    "That recovery code was used or replaced already. Each one works once: use the newest one you wrote down.",
);

#[derive(Debug)]
enum Session {
    Challenged {
        nonce: [u8; 32],
        since: u64,
    },
    /// Proved a recovery code and has no device yet (spike 17). Nothing
    /// but `RecoverNext` and `RecoverEntry` is taken from it, and new
    /// entries in this person's name from anybody else wait until it ends
    /// ([`SyncNode::hold`]).
    Recovering {
        key: PublicKey,
        identity: IdentityId,
        device: PublicKey,
        since: u64,
        /// The invite that lets them back in, if they were removed.
        invite: Option<InviteId>,
        /// [`Report`], encoded.
        report: Vec<u8>,
        /// The last part sent.
        part: u32,
    },
    Authed {
        identity: IdentityId,
        device: PublicKey,
    },
    Refused {
        since: u64,
        /// Signed in, but removed or banned: may send one `Appeal`
        /// (spike 10).
        appeal: Option<(IdentityId, PublicKey)>,
    },
}

/// Things worth telling the person running the host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostEvent {
    /// This computer has another address now, or the router changed its
    /// mind. Members hear of it as long as their connection holds.
    Moved {
        /// How people reach it, in plain words.
        to: String,
    },
    /// A new member joined with an invite.
    Joined {
        /// Who.
        identity: IdentityId,
        /// An agent.
        agent: bool,
    },
    /// A known device connected.
    Connected {
        /// Who.
        identity: IdentityId,
    },
    /// A join or sign-in was refused.
    Refused {
        /// The refusal code.
        code: String,
    },
    /// A member asked for an invite link.
    InviteCreated,
    /// A moderator turned off the open invite links (spike 10).
    InvitesRevoked {
        /// Who.
        by: IdentityId,
        /// How many were open.
        count: usize,
    },
    /// Someone removed or banned was disconnected (spike 10).
    PutOut {
        /// Who.
        identity: IdentityId,
        /// Why.
        why: Ended,
    },
    /// Someone used their recovery code (spike 17).
    Recovered {
        /// Who.
        identity: IdentityId,
    },
    /// The owner said they saved their recovery code, so there can be
    /// invite links from now on (spike 17).
    OwnerCodeSaved,
    /// An app wanted to remove a device with something this server can't
    /// read, and it was ignored (spike 17). Once per connection.
    RemovalUnread {
        /// Whose app.
        identity: IdentityId,
    },
    /// This server's data was put back to an earlier state, and entries are
    /// missing (spike 17). Until it has them again, it doesn't fully check
    /// removals of devices and recoveries, and confirms no messages.
    PutBack,
    /// It has them again.
    HistoryBack,
    /// Somebody handed over as much as anybody may at once, and the rest
    /// waits. Once per person and hour.
    AtLimit {
        /// Whose app it came from. Not always who signed it.
        identity: IdentityId,
        /// What they call themselves.
        name: Option<String>,
        /// The device it came from. It can be a stolen one.
        device: PublicKey,
    },
    /// Somebody wanted to start a thread or DM, and there is no room left
    /// for them and whoever came in by the same link. Once an hour.
    NoRoom {
        /// Who has used it up: those who started the most, what they call
        /// themselves and how many. At most three.
        most: Vec<(IdentityId, Option<String>, usize)>,
    },
    /// Somebody's app handed over more private messages than it may: far
    /// more than anybody writes. Once per person and hour. Nothing says for
    /// whom they were.
    MailFlood {
        /// Whose app.
        identity: IdentityId,
        /// What they call themselves.
        name: Option<String>,
    },
    /// More than half of the room for private messages that wait is used.
    /// Once a day.
    MailFilling {
        /// How much of it.
        percent: usize,
    },
    /// At the start, something in the file with the private messages that
    /// wait couldn't be read.
    MailDamaged {
        /// Nothing in it could. It was set aside, and a new one begun.
        aside: bool,
        /// Otherwise: how many pieces.
        pieces: usize,
    },
}

/// Ticks between two looks at who has room for a thread or DM.
const LOOK_FOR_ROOM: u64 = 20;

/// The server.
#[derive(Debug)]
pub struct HostCore {
    profile: Profile,
    node: SyncNode,
    book: InviteBook,
    local: PeerId,
    identity: IdentityId,
    statement_key: PublicKey,
    sessions: BTreeMap<PeerId, Session>,
    out: VecDeque<Out>,
    tick: u64,
    dials: Vec<TransportDial>,
    events: VecDeque<HostEvent>,
    clock: fn() -> u64,
    groups: Groups,
    group_due: bool,
    /// How each authenticated device wants to appear (spike 7). Memory
    /// only.
    presence: BTreeMap<PeerId, PresenceStatus>,
    /// The list last sent.
    presence_sent: Vec<(IdentityId, PresenceStatus)>,
    /// Sessions that need the list even if it didn't change.
    presence_new: BTreeSet<PeerId>,
    /// A device changed how it appears, or went away.
    presence_dirty: bool,
    /// Stored files (spike 9).
    files: HostFiles,
    files_due: bool,
    /// The membership heads the sessions were last checked at (spike 10).
    checked_at: Vec<EntryId>,
    /// Whose app is new enough to read what is in the community ([`LEVEL`]):
    /// it said so on this connection.
    up_to_date: BTreeSet<PeerId>,
    /// How much each person was held back lately ([`HOLD_FULL`]).
    held_for: BTreeMap<IdentityId, u64>,
    /// When that was counted last.
    held_at: u64,
    /// What [`HostCore::time_is`] said last. `None`: ticks are the time.
    time: Option<u64>,
    /// Whose unreadable removal was reported already.
    unread: BTreeSet<PeerId>,
    /// [`HostEvent::PutBack`] was the last word about that.
    put_back: bool,
    /// When [`HostEvent::AtLimit`] was said of each person.
    at_limit: BTreeMap<IdentityId, u64>,
    /// When [`HostEvent::NoRoom`] was said, by who had started the most.
    no_room: BTreeMap<IdentityId, u64>,
    /// Who was told that there is no room for a thread or DM of theirs.
    told_no_room: BTreeSet<PeerId>,
    /// When [`HostEvent::MailFlood`] was said of each person, and
    /// [`HostEvent::MailFilling`].
    mail_flood: BTreeMap<IdentityId, u64>,
    mail_filling: Option<u64>,
    /// Sealed envelopes that wait for their devices. `None` as long as
    /// private messages are off ([`crate::mail::switch`]).
    mail: Option<Desk>,
    /// The membership heads the mailbox knows. `None`: not since the start.
    mail_at: Option<Vec<EntryId>>,
    /// Trouble with its file, for the next drain.
    mail_error: Option<CoreError>,
}

/// Why `identity` may not be connected with `device`, if so: the device
/// isn't theirs any more (spike 15), or they are banned, removed (it exists
/// but isn't a member), or an agent whose owner isn't a member.
fn ended(
    view: &MembershipView,
    state: &CommunityState,
    identity: &IdentityId,
    device: &PublicKey,
) -> Option<Ended> {
    if !view.device_valid_at(identity, device, &view.heads()) {
        Some(if view.put_out_by_recovery(identity, device) {
            Ended::Recovered
        } else {
            Ended::DeviceRemoved
        })
    } else if state.is_banned(identity) {
        Some(Ended::Banned)
    } else if !state.is_member(identity) {
        Some(Ended::Removed)
    } else if view.stopped_with_owner(state, identity).is_some() {
        Some(Ended::AgentStopped)
    } else {
        None
    }
}

/// The devices, at `heads`, of every member who is a person: neither a
/// server nor an agent.
fn people_at(view: &MembershipView, heads: &[EntryId]) -> BTreeMap<PublicKey, IdentityId> {
    let past = view.graph().closure_of_ids(heads);
    let state = view.state_shared(heads);
    let members = state.members.keys().filter(|id| {
        state.is_member(id)
            && !state.servers.contains(id)
            && view.identities().agent_of(view.graph(), id).is_none()
    });
    let each = members.flat_map(|id| {
        let devices = view.identities().devices_in(view.graph(), id, &past);
        devices.into_iter().map(|d| (d, *id))
    });
    each.collect()
}

/// How often (ticks) the host re-checks the presence list, so that a
/// member removed meanwhile drops out of it and stops receiving it.
const PRESENCE_CHECK: u64 = 20;

/// The refusal codes of a [`Control::RevokeInvites`] (spike 10), so an app
/// can tell them from the refusal of an invite it asked for.
pub(crate) const LINKS_NOT_ALLOWED: &str = "links.not_allowed";
/// See [`LINKS_NOT_ALLOWED`].
pub(crate) const LINKS_FAILED: &str = "links.failed";

/// The code of the refusal to make an invite link before the owner saved
/// their recovery code (spike 17).
pub const SAVE_CODE_FIRST: &str = "invite.save_code_first";

/// The code of the refusal of an app that can't read what is in this
/// community (spike 17; see [`crate::control`]).
pub const APP_TOO_OLD: &str = "app.too_old";
const APP_TOO_OLD_WORDS: &str = "This community needs a newer version of Pooch than the one on this device. Update Pooch and open it again. Nothing is lost.";

/// Largest MLS Welcome sent inline in the control `Welcome`; a larger one
/// (a big group) is fetched from the key log by sync instead.
const INLINE_WELCOME_MAX: usize = 16 * 1024;

fn refuse(code: &str, message: &str) -> Control {
    Control::Refused {
        code: code.into(),
        message: message.into(),
    }
}

/// By which link each person came in: the first one they used.
fn links(book: &InviteBook) -> BTreeMap<IdentityId, usize> {
    let mut by = BTreeMap::new();
    for (n, r) in book.records.iter().enumerate() {
        for who in &r.used_by {
            by.entry(*who).or_insert(n);
        }
    }
    by
}

impl HostCore {
    /// Starts a server over an open host profile. `local` is the server's
    /// transport identity; `dials` go into invite links.
    pub fn new(
        mut profile: Profile,
        store: CommunityStore,
        local: PeerId,
        dials: Vec<TransportDial>,
    ) -> Result<HostCore, CoreError> {
        // Spike 8: the server signs heads statements with its own device
        // key, as its identity (a sequencer: it is in the server list).
        let statement = profile.device.duplicate();
        let statement_key = statement.public();
        let identity = profile.config.identity_id()?;
        let stated = profile.stated(&store);
        let host = profile
            .config
            .host
            .as_mut()
            .ok_or_else(|| CoreError::corrupt("profile.json", "not a host profile"))?;
        let mut cfg = NodeConfig::server(identity, statement).with_max_frame(MAX_FRAME - 1);
        cfg.stated = stated;
        let limits = host.files;
        profile.save_config()?;
        let history = crate::group::config_for(&profile)
            .history
            .unwrap_or(pooch_group::HistoryPolicy::Everything);
        let files = HostFiles::open(
            &profile.dir().join(crate::files::DIR),
            &store,
            limits,
            history,
        )?;
        let mut node = SyncNode::from_store(cfg, store);
        node.enable_journal();
        node.enable_statement_journal();
        let book = profile.read_invites()?;
        node.came_in_by(links(&book));
        let groups = Groups::load(&profile)?;
        let on = crate::mail::switch::is_on();
        let mut mail = on.then(|| Desk::open(profile.dir())).transpose()?;
        // Perhaps it stopped after a statement with the root was saved and
        // before that was noted. No other may carry it.
        if let Some(mail) = &mut mail
            && let Some(root) = mail.root()
        {
            let mut mine = node.store().statements();
            if mine.any(|s| s.device == statement_key && s.mail == root) {
                mail.root_is_stated()?;
            }
        }
        let (aside, pieces) = mail.as_ref().map(Desk::damage).unwrap_or_default();
        let damaged = aside || pieces > 0;
        let damaged = damaged.then_some(HostEvent::MailDamaged { aside, pieces });
        Ok(HostCore {
            mail_flood: BTreeMap::new(),
            mail_filling: None,
            mail,
            mail_at: None,
            mail_error: None,
            groups,
            group_due: true,
            profile,
            node,
            book,
            local,
            identity,
            statement_key,
            sessions: BTreeMap::new(),
            out: VecDeque::new(),
            tick: 0,
            dials,
            events: damaged.into_iter().collect(),
            clock: crate::entries::now_secs,
            presence: BTreeMap::new(),
            presence_sent: Vec::new(),
            presence_new: BTreeSet::new(),
            presence_dirty: false,
            files,
            files_due: true,
            checked_at: Vec::new(),
            up_to_date: BTreeSet::new(),
            held_for: BTreeMap::new(),
            held_at: 0,
            time: None,
            unread: BTreeSet::new(),
            at_limit: BTreeMap::new(),
            no_room: BTreeMap::new(),
            told_no_room: BTreeSet::new(),
            put_back: false,
        })
    }

    /// What time it is, in ticks since the start. The seconds that a
    /// removal may have missed ([`pooch_sync::GRACE`]) and the minute of a
    /// recovery go by this from then on, so that they don't get longer on a
    /// server that is too busy to tick on time. Everything else counts
    /// ticks, and so do these without it (in tests).
    pub fn time_is(&mut self, ticks: u64) {
        self.time = Some(ticks);
        self.node.time_is(ticks);
    }

    fn time(&self) -> u64 {
        self.time.unwrap_or(self.tick)
    }

    /// Tells whoever runs the server who is at a limit.
    fn tell_limited(&mut self) {
        let now = self.time();
        self.at_limit.retain(|_, at| now < *at + HOUR);
        for (identity, device) in self.node.take_limited() {
            if self.at_limit.insert(identity, now).is_none() {
                let state = self.node.store().membership().state();
                let name = state.profiles.get(&identity).map(|p| p.name.clone());
                self.events.push_back(HostEvent::AtLimit {
                    identity,
                    name,
                    device,
                });
            }
        }
    }

    /// Tells whoever runs the server who fills mailboxes, and when a lot of
    /// the room is used.
    fn tell_mail_floods(&mut self) {
        let now = self.time();
        let Some(mail) = &mut self.mail else {
            return;
        };
        self.mail_flood.retain(|_, at| now < *at + HOUR);
        let (floods, percent) = (mail.take_floods(), mail.used_percent());
        for identity in floods {
            if self.mail_flood.insert(identity, now).is_none() {
                let state = self.node.store().membership().state();
                let name = state.profiles.get(&identity).map(|p| p.name.clone());
                self.events
                    .push_back(HostEvent::MailFlood { identity, name });
            }
        }
        if !self.tick.is_multiple_of(LOOK_FOR_ROOM)
            || self.mail_filling.is_some_and(|at| now < at + 24 * HOUR)
        {
            return;
        }
        if percent >= 50 {
            self.mail_filling = Some(now);
            self.events.push_back(HostEvent::MailFilling { percent });
        }
    }

    /// Tells whoever runs the server who has used up the room for threads
    /// and DMs, not who was refused: they may have started none.
    fn tell_no_room(&mut self) {
        let now = self.time();
        self.no_room.retain(|_, at| now < *at + HOUR);
        for (_, mut most) in self.node.take_no_room() {
            most.truncate(3);
            let Some((first, _)) = most.first() else {
                continue;
            };
            if self.no_room.insert(*first, now).is_none() {
                let state = self.node.store().membership().state();
                let name = |who| state.profiles.get(who).map(|p| p.name.clone());
                let most = most.iter().map(|(who, n)| (*who, name(who), *n));
                let most = most.collect();
                self.events.push_back(HostEvent::NoRoom { most });
            }
        }
    }

    /// Tells the apps whose person can't start a thread or DM, and those
    /// whose person can again.
    fn tell_room(&mut self) {
        if !self.tick.is_multiple_of(LOOK_FOR_ROOM) || !self.node.take_room_changed() {
            return;
        }
        let of = self.sessions.iter().filter_map(|(p, s)| match s {
            Session::Authed { identity, device } => Some((*p, (*identity, *device))),
            _ => None,
        });
        let (peers, who): (Vec<PeerId>, Vec<_>) = of.unzip();
        for (peer, left) in peers.into_iter().zip(self.node.may_start_logs(&who)) {
            self.say_room(peer, left);
        }
    }

    fn say_room(&mut self, peer: PeerId, left: bool) {
        let news = if left {
            self.told_no_room.remove(&peer)
        } else {
            self.told_no_room.insert(peer)
        };
        if news {
            self.node.holds_back(&peer, !left);
            self.send_control(peer, &Control::Room { left });
        }
    }

    /// Tells whoever runs the server, here and for `pooch doctor`, when it
    /// turns out that its data was put back, and when all is there again.
    fn tell_put_back(&mut self) -> Result<(), CoreError> {
        let is = self.node.lost_something();
        if is != self.put_back {
            self.put_back = is;
            self.events.push_back(if is {
                HostEvent::PutBack
            } else {
                HostEvent::HistoryBack
            });
        }
        if let Some(h) = self.profile.config.host.as_mut()
            && h.put_back != is
        {
            h.put_back = is;
            self.profile.save_config()?;
        }
        Ok(())
    }

    /// The limits on files (spike 9).
    pub fn file_limits(&self) -> FileLimits {
        self.files.limits()
    }

    /// Changes the limits on files and tells everyone connected. Files
    /// already stored stay.
    pub fn set_file_limits(&mut self, limits: FileLimits) -> Result<(), CoreError> {
        limits.check()?;
        if let Some(h) = self.profile.config.host.as_mut() {
            h.files = limits;
        }
        self.profile.save_config()?;
        self.files.set_limits(limits);
        let to: Vec<PeerId> = self
            .sessions
            .iter()
            .filter(|(_, s)| matches!(s, Session::Authed { .. }))
            .map(|(p, _)| *p)
            .collect();
        for p in to {
            self.send_limits(p);
        }
        Ok(())
    }

    /// Bytes set aside for files.
    pub fn files_used(&self) -> u64 {
        self.files.used()
    }

    /// The stored files (tests).
    #[doc(hidden)]
    pub fn file_store(&self) -> &pooch_files::store::FileStore {
        self.files.store()
    }

    /// What the server answers to a file message from anyone at all, with
    /// no connection or sign-in in the way (tests).
    #[cfg(test)]
    pub(crate) fn file_answer(&mut self, who: Asker, m: FileMsg, now: u64) -> Vec<FileMsg> {
        self.files.handle(self.node.store(), who, m, now);
        std::iter::from_fn(|| self.files.next_out())
            .map(|(_, m)| m)
            .collect()
    }

    /// Stores an entry without asking [`SyncNode::take_in`] if a server
    /// would take it: for what a server from before that has, or a dishonest
    /// one lets through. Only in tests.
    #[cfg(test)]
    pub(crate) fn store_past_the_door(&mut self, entry: &[u8]) {
        let _ = self.node.add_local(entry);
    }

    /// The node, for its limits.
    #[cfg(test)]
    pub(crate) fn node_mut(&mut self) -> &mut SyncNode {
        &mut self.node
    }

    /// Hands an entry over at the door, as the control channel does.
    #[cfg(test)]
    pub(crate) fn take_in(&mut self, entry: &[u8]) -> Result<(), pooch_sync::LocalError> {
        self.node.take_in(entry).map(|_| ())
    }

    /// The next write of entries fails.
    #[cfg(test)]
    pub(crate) fn disk_is_full(&mut self) {
        self.profile.disk_is_full = true;
    }

    /// The server's file housekeeping as it would run at `now` (tests).
    #[cfg(test)]
    pub(crate) fn sweep_files(&mut self, now: u64) {
        self.files.sweep(self.node.store(), now);
    }

    fn send_limits(&mut self, to: PeerId) {
        let max_file = self.files.limits().max_file;
        self.out.push_back(Out::Send {
            to,
            bytes: crate::files::frame(&FileMsg::Limits { max_file }),
        });
    }

    /// A file channel frame from a signed-in session.
    fn on_file(&mut self, from: PeerId, bytes: &[u8]) {
        let Some(Session::Authed { identity, device }) = self.sessions.get(&from) else {
            return;
        };
        let Ok(m) = FileMsg::decode(bytes) else {
            return;
        };
        let who = Asker {
            peer: from,
            identity: *identity,
            device: *device,
        };
        self.files.handle(self.node.store(), who, m, (self.clock)());
    }

    /// Who appears online or idle now: authenticated current members whose
    /// app said so, best status per identity, hidden devices left out
    /// (spike 7).
    pub fn presence(&self) -> Vec<(IdentityId, PresenceStatus)> {
        let state = self.node.store().membership().state();
        let mut best: BTreeMap<IdentityId, PresenceStatus> = BTreeMap::new();
        for (peer, status) in &self.presence {
            if *status == PresenceStatus::Hidden {
                continue;
            }
            let Some(Session::Authed { identity, .. }) = self.sessions.get(peer) else {
                continue;
            };
            if !state.is_member(identity) {
                continue;
            }
            best.entry(*identity)
                .and_modify(|s| *s = (*s).min(*status))
                .or_insert(*status);
        }
        best.into_iter().collect()
    }

    /// Sends the presence list to every authenticated current member if it
    /// changed, and to new sessions in any case. Nobody else ever gets it.
    fn send_presence(&mut self) {
        let list = self.presence();
        let changed = list != self.presence_sent;
        let state = self.node.store().membership().state();
        let to: Vec<PeerId> = self
            .sessions
            .iter()
            .filter_map(|(p, s)| match s {
                Session::Authed { identity, .. } if state.is_member(identity) => Some(*p),
                _ => None,
            })
            .filter(|p| changed || self.presence_new.contains(p))
            .collect();
        self.presence_new.clear();
        if to.is_empty() && !changed {
            return;
        }
        self.presence_sent = list.clone();
        let msg = Control::PresenceList { entries: list };
        for p in to {
            self.send_control(p, &msg);
        }
    }

    fn forget_session(&mut self, peer: &PeerId) {
        if self.presence.remove(peer).is_some() {
            self.presence_dirty = true;
        }
        self.presence_new.remove(peer);
        self.files.peer_gone(peer);
        if let Some(mail) = &mut self.mail {
            mail.gone(peer);
        }
    }

    /// Changes the limits of the mailbox (tests).
    #[doc(hidden)]
    pub fn set_mail_limits(&mut self, limits: MailLimits) {
        if let Some(mail) = &mut self.mail {
            mail.limits = limits;
        }
    }

    /// What the server signed last (tests).
    #[cfg(test)]
    pub(crate) fn last_statement(&self) -> Option<&pooch_wire::statement::HeadsStatement> {
        self.node.last_statement()
    }

    /// Whether the mailbox takes nothing until a statement is signed (tests).
    #[cfg(test)]
    pub(crate) fn mail_is_unstated(&self) -> bool {
        self.mail.as_ref().is_some_and(Desk::is_unstated)
    }

    /// That a root is stated can't be written down (tests).
    #[cfg(test)]
    pub(crate) fn mail_root_stays(&mut self) {
        if let Some(mail) = &mut self.mail {
            mail.shelf().root_stays = true;
        }
    }

    fn today(&self) -> u32 {
        u32::try_from((self.clock)() / 86_400).unwrap_or(u32::MAX)
    }

    /// Tells the mailbox who may have mail, if that changed.
    fn tell_mail(&mut self) -> Result<(), CoreError> {
        let Some(mail) = &mut self.mail else {
            return Ok(());
        };
        let view = self.node.store().membership();
        let heads = view.heads();
        if self.mail_at.as_ref() == Some(&heads) {
            return Ok(());
        }
        let was = match (&self.mail_at, mail.was_at()) {
            (Some(at), _) => Some(at.clone()),
            (None, Some([])) => None, // it couldn't note them
            // Or the server stopped before the last ones were on the disk.
            (None, Some(at)) => at
                .iter()
                .all(|h| view.graph().contains(h))
                .then(|| at.to_vec()),
            (None, None) => Some(heads.clone()),
        };
        let now = people_at(view, &heads);
        let past = view.graph().closure_of_ids(&heads);
        let ever = view.ever_added();
        let all = ever.iter().flat_map(|id| {
            let all = view.identities().devices_in(view.graph(), id, &past);
            all.into_iter().map(|d| (d, *id))
        });
        let out = all.filter(|(d, _)| !now.contains_key(d)).collect();
        let before = was.map(|was| people_at(view, &was));
        mail.community_is(&heads, People { now, before, out })?;
        self.mail_at = Some(heads);
        self.state_mail();
        Ok(())
    }

    /// Tells the node what the next statement has to say about the mailbox.
    fn state_mail(&mut self) {
        if let Some(mail) = &self.mail {
            self.node.state_mail(mail.root(), mail.is_building());
        }
    }

    /// Lets the mailbox go on once its root is in a statement that is on the
    /// disk, and the last one covers all that it knows of. These can be two:
    /// more may have come in right after the first was signed.
    fn mail_is_stated(&mut self) -> Result<(), CoreError> {
        let Some(mail) = self.mail.as_mut().filter(|m| m.is_unstated()) else {
            return Ok(());
        };
        let Some((s, at)) = self.node.last_statement().zip(self.mail_at.as_ref()) else {
            return Ok(());
        };
        if mail.root() == Some(s.mail) {
            mail.root_is_stated()?;
        }
        let graph = self.node.store().membership().graph();
        let covered = graph.closure_of_ids(s.heads_of(&self.node.store().community()));
        let covers = |h: &EntryId| graph.idx(h).is_some_and(|n| covered.contains(n));
        if at.iter().all(covers) && mail.root().is_none() && !mail.is_building() {
            mail.all_is_stated();
        }
        self.state_mail();
        Ok(())
    }

    /// A mailbox frame from a signed-in session. It is never told to
    /// anybody, nor counted anywhere but in the mailbox's own memory.
    fn on_mail(&mut self, from: PeerId, bytes: &[u8]) {
        if self.mail.is_none() {
            return;
        }
        let Some(Session::Authed { identity, device }) = self.sessions.get(&from) else {
            return;
        };
        let who = Who {
            peer: from,
            identity: *identity,
            device: *device,
        };
        let Ok(m) = MailMsg::decode(bytes) else {
            return;
        };
        let mut done = self.tell_mail();
        if let Some(mail) = &mut self.mail {
            done = done.and_then(|()| mail.handle(who, m));
        }
        self.mail_error = self.mail_error.take().or(done.err());
    }

    /// Replaces the wall clock (seconds), for tests of expiry.
    pub fn set_clock(&mut self, clock: fn() -> u64) {
        self.clock = clock;
    }

    /// The store.
    pub fn store(&self) -> &CommunityStore {
        self.node.store()
    }

    /// The sync node.
    pub fn node(&self) -> &SyncNode {
        &self.node
    }

    /// The profile.
    pub fn profile(&self) -> &Profile {
        &self.profile
    }

    /// The group engine. In default mode the server is a member of every
    /// channel's group, open or restricted (not of DMs).
    pub fn groups(&self) -> &Groups {
        &self.groups
    }

    /// The group engine, for tests that simulate crashes.
    #[doc(hidden)]
    pub fn groups_mut(&mut self) -> &mut Groups {
        &mut self.groups
    }

    /// As if the limit for judging the log again was used up already.
    #[cfg(test)]
    pub(crate) fn judge_nothing_again(&mut self) {
        self.groups.judge_nothing_again(&self.profile);
    }

    /// Lets go of the profile lock before a simulated restart.
    pub(crate) fn release_lock(&mut self) {
        self.profile.release_lock();
    }

    fn run_groups(&mut self) -> Result<(), CoreError> {
        // The group engine counts in milliseconds (weeks, the 72-hour fork
        // window, sequencer waits, entry timestamps); `self.clock` is the
        // invite clock, in seconds.
        let now = crate::entries::now_ms();
        let whole = !self.node.lost_something();
        self.groups
            .step(&mut self.node, &mut self.profile, whole, now)?;
        // The founding welcome, sealed, once #general's group exists.
        if let Some(text) = self.profile.config.pending_welcome.clone() {
            let state = self.node.store().membership().state();
            let general = state
                .channels
                .iter()
                .find(|(_, info)| info.name == "general")
                .map(|(id, _)| *id);
            if let Some(g) = general
                && self.groups.can_post(self.node.store(), &g).is_ok()
            {
                let body = Body::Message(pooch_wire::body::Message {
                    text,
                    ..pooch_wire::body::Message::default()
                });
                self.groups
                    .post(&mut self.node, &mut self.profile, g, &body, now)?;
                self.profile.config.pending_welcome = None;
                self.profile.save_config()?;
            }
        }
        Ok(())
    }

    /// Where invites point.
    pub fn dials(&self) -> &[TransportDial] {
        &self.dials
    }

    /// Changes where new invites point, and tells everybody who is connected
    /// and signed in.
    pub fn set_dials(&mut self, dials: Vec<TransportDial>) {
        if dials == self.dials {
            return;
        }
        self.dials = dials;
        if let Some(c) = self.addresses() {
            for peer in self.sessions.keys().copied().collect::<Vec<_>>() {
                if self.authed(&peer) {
                    self.send_control(peer, &c);
                }
            }
        }
    }

    /// Takes the next event for the console.
    pub fn next_event(&mut self) -> Option<HostEvent> {
        self.events.pop_front()
    }

    /// Identities with an authenticated connection.
    pub fn connected(&self) -> Vec<IdentityId> {
        self.sessions
            .values()
            .filter_map(|s| match s {
                Session::Authed { identity, .. } => Some(*identity),
                _ => None,
            })
            .collect()
    }

    /// Whether the owner still has to save their recovery code (spike 17).
    /// Not in a community from before there were codes: its owner can't
    /// have one.
    pub fn owner_code_missing(&self) -> bool {
        let store = self.node.store();
        let keys = store.membership().recovery_keys_of(&store.community());
        let saved = self.profile.config.host.as_ref();
        let saved = saved.and_then(|h| h.owner_code_saved.as_ref());
        !keys.is_empty()
            && !keys
                .iter()
                .any(|k| Some(&pooch_crypto::to_hex(&k.0)) == saved)
    }

    /// Makes an invite link. `max_uses = None` is unlimited until expiry.
    /// Refused until the owner has saved their recovery code: without it,
    /// one stolen or lost device could leave a community full of people
    /// without an owner for good (spike 17).
    pub fn create_invite(
        &mut self,
        lifetime_secs: u64,
        max_uses: Option<u32>,
    ) -> Result<String, CoreError> {
        if self.owner_code_missing() {
            return Err(CoreError::Refused {
                code: SAVE_CODE_FIRST.into(),
                message: "Nobody can be invited yet: this community's owner has to save their recovery code first. Without it, losing one device could leave the community without an owner for good.".into(),
            });
        }
        let now = (self.clock)();
        let secret = InviteSecret::generate().map_err(|_| CoreError::NoRandomness)?;
        let expires_at = now.saturating_add(lifetime_secs);
        let made_at = self.node.store().membership().heads();
        self.book.issue(&secret, now, expires_at, max_uses, made_at);
        self.profile.write_invites(&self.book)?;
        Ok(Invite {
            community: self.node.store().community(),
            transports: self.dials.clone(),
            backups: Vec::new(),
            secret,
            expires_at,
            max_uses,
        }
        .to_link())
    }

    /// Withdraws every open invite.
    pub fn revoke_invites(&mut self) -> Result<usize, CoreError> {
        let n = self.book.revoke_all((self.clock)());
        self.profile.write_invites(&self.book)?;
        Ok(n)
    }

    /// Open invites.
    pub fn open_invites(&self) -> usize {
        self.book.open((self.clock)()).count()
    }

    fn send_control(&mut self, to: PeerId, c: &Control) {
        self.out.push_back(Out::Send {
            to,
            bytes: c.to_frame(),
        });
    }

    fn refuse_session(&mut self, peer: PeerId, code: &str, message: &str) {
        self.send_control(peer, &refuse(code, message));
        self.sessions.insert(
            peer,
            Session::Refused {
                since: self.tick,
                appeal: None,
            },
        );
        self.events
            .push_back(HostEvent::Refused { code: code.into() });
    }

    /// Someone just told they were removed or banned sends what they did
    /// before they knew. Kept only if it makes them a member again by the
    /// rules everyone applies (a mutual removal, waiting for the owner).
    fn on_appeal(&mut self, from: PeerId, entries: &[Vec<u8>]) {
        let Some(Session::Refused { appeal, .. }) = self.sessions.get_mut(&from) else {
            return;
        };
        let (identity, device) = *match appeal {
            Some(a) => a,
            None => return,
        };
        *appeal = None;
        let store = self.node.store();
        let c = store.community();
        let view = store.membership();
        let new: Vec<SignedEntry> = entries
            .iter()
            .filter_map(|b| SignedEntry::decode(b).ok())
            .filter(|e| {
                let f = e.entry();
                let theirs = f.log == c && f.author == identity && f.device == device;
                theirs && CAN_APPEAL_WITH.contains(&f.kind) && !store.contains(&e.id())
            })
            .collect();
        let back = !new.is_empty()
            && view
                .plus(new.iter().cloned())
                .is_ok_and(|v| ended(&v, &v.state(), &identity, &device).is_none());
        // (While somebody uses their code, nothing new is taken in.)
        if back && new.iter().all(|e| self.node.take_in(e.bytes()).is_ok()) {
            self.events.push_back(HostEvent::Connected { identity });
            return self.welcome(from, identity, device, Vec::new());
        }
        let view = self.node.store().membership();
        let why = ended(view, &view.state(), &identity, &device).unwrap_or(Ended::Removed);
        self.refuse_session(from, why.code(), why.words());
    }

    fn welcome(
        &mut self,
        peer: PeerId,
        identity: IdentityId,
        device: PublicKey,
        mls_welcome: Vec<u8>,
    ) {
        self.send_welcome(peer, identity, mls_welcome);
        self.sessions
            .insert(peer, Session::Authed { identity, device });
        self.presence_new.insert(peer);
        self.node.belongs_to(peer, identity, device);
        self.node.peer_up(peer);
        self.told_no_room.remove(&peer);
        let left = self.node.may_start_a_log(&identity, &device);
        self.say_room(peer, left);
        if let Some(c) = self.addresses() {
            self.send_control(peer, &c);
        }
    }

    /// Where members can reach this server ([`crate::places`]).
    fn addresses(&self) -> Option<Control> {
        self.dials.iter().find_map(|d| match d {
            TransportDial::Iroh(d) => Some(Control::Addresses {
                relays: d.relays.clone(),
                direct: d.direct.clone(),
            }),
            TransportDial::Unknown { .. } => None,
        })
    }

    /// Changes the host's settings, and saves them.
    pub(crate) fn settings(
        &mut self,
        change: impl FnOnce(&mut crate::profile::HostConfig),
    ) -> Result<(), CoreError> {
        if let Some(h) = self.profile.config.host.as_mut() {
            change(h);
        }
        self.profile.save_config()
    }

    fn send_welcome(&mut self, peer: PeerId, identity: IdentityId, mls_welcome: Vec<u8>) {
        let genesis = self
            .node
            .store()
            .get(&self.node.store().community())
            .map(|g| g.bytes().to_vec())
            .unwrap_or_default();
        self.send_control(
            peer,
            &Control::Welcome {
                genesis,
                statement_key: self.statement_key,
                identity,
                mls_welcome,
            },
        );
    }

    fn on_control(&mut self, from: PeerId, bytes: &[u8]) {
        let Ok(msg) = Control::decode(bytes) else {
            if is_removal(bytes) && self.authed(&from) {
                return self.removal_unread(from);
            }
            self.refuse_session(
                from,
                "control.garbled",
                "Your app sent something the community couldn't read. Update Pooch and try again.",
            );
            return;
        };
        let session_nonce = match self.sessions.get(&from) {
            Some(Session::Challenged { nonce, .. }) => Some(*nonce),
            _ => None,
        };
        let signing_in = matches!(
            msg,
            Control::Join { .. }
                | Control::DeviceAuth { .. }
                | Control::Rejoin { .. }
                | Control::Recover { .. }
        );
        if signing_in && session_nonce.is_some() && !self.up_to_date.contains(&from) {
            return self.refuse_session(from, APP_TOO_OLD, APP_TOO_OLD_WORDS);
        }
        match (msg, session_nonce) {
            (Control::Level { level }, Some(_)) => {
                if level >= LEVEL {
                    self.up_to_date.insert(from);
                }
            }
            (
                Control::Join {
                    invite_id,
                    proof,
                    identity_genesis,
                    key_package,
                },
                Some(nonce),
            ) => self.on_join(
                from,
                nonce,
                invite_id,
                proof,
                &identity_genesis,
                &key_package,
            ),
            (
                Control::DeviceAuth {
                    identity,
                    device,
                    sig,
                },
                Some(nonce),
            ) => self.on_device_auth(from, nonce, identity, device, sig),
            (
                Control::CreateInvite {
                    lifetime_secs,
                    max_uses,
                },
                None,
            ) => {
                let Some(Session::Authed { identity, .. }) = self.sessions.get(&from) else {
                    return;
                };
                let role = self.node.store().membership().state().role(identity);
                if role.is_none_or(|r| r < Role::Mod) {
                    self.send_control(
                        from,
                        &refuse(
                            "invite.not_allowed",
                            "Only moderators, admins and the owner can make invite links.",
                        ),
                    );
                    return;
                }
                match self.create_invite(lifetime_secs, max_uses) {
                    Ok(link) => {
                        self.events.push_back(HostEvent::InviteCreated);
                        self.send_control(from, &Control::InviteCreated { link });
                    }
                    Err(e) => {
                        let words = match &e {
                            CoreError::Refused { message, .. } => message.clone(),
                            _ => e.to_string(),
                        };
                        self.send_control(from, &refuse(&e.code(), &words));
                    }
                }
            }
            (
                Control::Recover {
                    key,
                    device,
                    invite,
                    sig,
                },
                Some(nonce),
            ) => self.on_recover(from, nonce, key, device, invite, sig),
            (Control::RecoverNext { part }, None) => self.on_recover_next(from, part),
            (Control::RecoverEntry { entry }, None) => self.on_recover_entry(from, &entry),
            (Control::RemoveDevice { entry }, None) => self.on_remove_device(from, &entry),
            (Control::ReplaceCode { entry }, None) => self.on_replace_code(from, &entry),
            (Control::CodeSaved { key }, None) => self.on_code_saved(from, key),
            (
                Control::Rejoin {
                    invite_id,
                    proof,
                    identity,
                    device,
                    sig,
                },
                Some(nonce),
            ) => self.on_rejoin(from, nonce, invite_id, proof, identity, device, sig),
            (Control::Appeal { entries }, None) => self.on_appeal(from, &entries),
            (Control::RevokeInvites, None) => {
                let Some(Session::Authed { identity, .. }) = self.sessions.get(&from) else {
                    return;
                };
                let by = *identity;
                let role = self.node.store().membership().state().role(&by);
                if role.is_none_or(|r| r < Role::Mod) {
                    self.send_control(
                        from,
                        &refuse(
                            LINKS_NOT_ALLOWED,
                            "Only moderators, admins and the owner can turn off invite links.",
                        ),
                    );
                    return;
                }
                match self.revoke_invites() {
                    Ok(count) => {
                        self.events
                            .push_back(HostEvent::InvitesRevoked { by, count });
                        self.send_control(
                            from,
                            &Control::InvitesRevoked {
                                count: u32::try_from(count).unwrap_or(u32::MAX),
                            },
                        );
                    }
                    Err(_) => self.send_control(
                        from,
                        &refuse(
                            LINKS_FAILED,
                            "The server couldn't turn off the invite links. Try again.",
                        ),
                    ),
                }
            }
            (Control::Presence { status }, None) => {
                if matches!(self.sessions.get(&from), Some(Session::Authed { .. })) {
                    self.presence.insert(from, status);
                    self.presence_dirty = true;
                    // The app says this right after signing in: tell it
                    // the file limit now that it is listening.
                    self.send_limits(from);
                }
            }
            _ => {} // out of order: ignore
        }
    }

    fn on_join(
        &mut self,
        from: PeerId,
        nonce: [u8; 32],
        invite_id: [u8; 16],
        proof: pooch_crypto::Mac,
        identity_genesis: &[u8],
        key_package: &[u8],
    ) {
        let c = self.node.store().community();
        let g = match SignedEntry::decode(identity_genesis) {
            Ok(g) => g,
            Err(_) => {
                return self.refuse_session(
                    from,
                    "join.malformed",
                    "Your app sent a join request the community couldn't read. Update Pooch and try again.",
                );
            }
        };
        let f = g.entry();
        if f.kind != Kind::IDENTITY_GENESIS || f.community != c || f.log != c || !f.author.is_zero()
        {
            return self.refuse_session(
                from,
                "join.malformed",
                "Your app sent a join request for a different community. Ask for a new link.",
            );
        }
        let identity = g.id();
        // The joiner's MLS KeyPackage: a key-log entry signed by the same
        // device, as that identity (spike 4).
        let kp = match SignedEntry::decode(key_package) {
            Ok(kp)
                if kp.entry().kind == Kind::KEY_PACKAGE
                    && kp.entry().community == c
                    && kp.entry().log == self.node.store().key_log()
                    && kp.entry().author == identity
                    && kp.entry().device == f.device =>
            {
                kp
            }
            _ => {
                return self.refuse_session(
                    from,
                    "join.bad_keys",
                    "Your app sent encryption keys the community couldn't use. Update Pooch and try again.",
                );
            }
        };
        let kp_tls = match Body::decode(Kind::KEY_PACKAGE, &kp.entry().body) {
            Ok(Body::KeyPackage(b)) => b.key_package,
            _ => Vec::new(),
        };
        let transcript = JoinTranscript {
            community: c,
            host_peer: self.local.0,
            joiner_peer: from.0,
            challenge: nonce,
            identity_genesis,
            key_package,
        };
        if let Err(r) = self.book.check(
            &invite_id,
            &transcript,
            &proof,
            &identity,
            false,
            (self.clock)(),
        ) {
            let (code, words) = (r.code(), r.to_string());
            return self.refuse_session(from, code, &words);
        }
        let store = self.node.store();
        // Nothing in a `Join` proves who sends it, and everything in it but
        // the invite proof is public to members: only `Rejoin` and
        // `DeviceAuth`, which are signed, speak for a known identity.
        if store.contains(&identity) {
            return self.refuse_session(
                from,
                "join.known",
                "That identity has already been in this community. Open the community on the device it joined with.",
            );
        }
        let agent_of = match Body::decode(f.kind, &f.body) {
            Ok(Body::IdentityGenesis(b)) if b != IdentityGenesis::Server => b.agent_of(),
            // Only whoever founds a community can say that this is a server.
            _ => {
                return self.refuse_session(
                    from,
                    "join.garbled",
                    "Your app sent something the community couldn't read. Update Pooch and try again.",
                );
            }
        };
        if agent_of.is_some_and(|o| !store.membership().state().is_member(&o)) {
            return self.refuse_session(
                from,
                "join.no_owner",
                "The person who runs this agent isn't in this community, so it can't join.",
            );
        }
        if let Some((code, words)) = self.cant_let_in(identity) {
            return self.refuse_session(from, code, &words);
        }
        if let Err(e) = self.node.take_in(identity_genesis) {
            return self.refuse_session(
                from,
                "join.out_of_date",
                &format!(
                    "The community changed while you were joining. Try the link again. ({e:?})"
                ),
            );
        }
        if let Err((code, words)) = self.add_member(identity) {
            return self.refuse_session(from, &code, &words);
        }
        if !self.node.store().contains(&kp.id())
            && let Err(e) = self.node.take_in(kp.bytes())
        {
            return self.refuse_session(
                from,
                "join.bad_keys",
                &format!("The community couldn't store your encryption keys. Try again. ({e:?})"),
            );
        }
        if let Err((code, words)) = self.joined(&invite_id, identity, agent_of.is_some()) {
            return self.refuse_session(from, &code, &words);
        }
        let mls_welcome = self
            .groups
            .welcome_for(self.node.store(), &kp_tls)
            .filter(|w| w.len() <= INLINE_WELCOME_MAX)
            .unwrap_or_default();
        self.welcome(from, identity, f.device, mls_welcome);
    }

    /// Why this server can't let `identity` in now, as a code and in plain
    /// words. Asked before anything about them is stored: what is in the
    /// membership log stays for good. (Somebody new isn't in the log yet.)
    fn cant_let_in(&self, identity: IdentityId) -> Option<(&'static str, String)> {
        let view = self.node.store().membership();
        let body = Body::MemberAdd(MemberAdd { identity });
        let device = self.profile.device.public();
        let (code, words) = match view.check_new(&self.identity, &device, &body) {
            Ok(()) | Err(Reason::UnknownIdentity) => return None,
            // It may have been different in what is missing.
            Err(_) if self.node.lost_something() => (
                "join.history_lost",
                "This community's server lost a part of its history and is getting it back from the members. Try again in a few minutes.".into(),
            ),
            Err(Reason::OnlyTheOwner) => (
                "join.was_server",
                "You are on the list of this community's servers. Only the owner can let you in.".into(),
            ),
            Err(
                Reason::InsufficientRank | Reason::AuthorNotMember | Reason::DeviceNotValid,
            ) => (
                "join.server_off",
                "This community's server isn't allowed to let people in at the moment. Only the owner can change that.".into(),
            ),
            Err(why) => (
                "join.failed",
                format!("The community couldn't add you. Try again later. ({why:?})"),
            ),
        };
        Some((code, words))
    }

    /// Signs and stores the `member_add` for a joiner.
    fn add_member(&mut self, identity: IdentityId) -> Result<(), (String, String)> {
        let say = |e: CoreError| (e.code(), e.to_string());
        let seq = next_seq(
            self.node.store(),
            &self.profile.device.public(),
            self.profile.config.next_seq,
        );
        let add = membership_entry(
            self.node.store(),
            &self.profile.device,
            self.identity,
            seq,
            &Body::MemberAdd(MemberAdd { identity }),
            now_ms(),
        );
        self.profile.config.next_seq = seq + 1;
        self.profile.save_config().map_err(say)?;
        let failed = |why: String| {
            (
                "join.failed".to_string(),
                format!("The community couldn't add you. Try again later. ({why})"),
            )
        };
        match self.node.add_local(add.bytes()) {
            Ok(r) if r.status.is_accepted() => Ok(()),
            Ok(r) => Err(failed(format!("{:?}", r.status))),
            Err(e) => Err(failed(format!("{e:?}"))),
        }
    }

    /// After a joiner was added: notes the invite's use, and commits the
    /// add now (the server is the first committer and sequencer) so the
    /// Welcome can ride along with the answer.
    fn joined(
        &mut self,
        invite: &pooch_invite::InviteId,
        identity: IdentityId,
        agent: bool,
    ) -> Result<(), (String, String)> {
        let say = |e: CoreError| (e.code(), e.to_string());
        if self.book.record_use(invite, identity) {
            self.profile.write_invites(&self.book).map_err(say)?;
            self.node.came_in_by(links(&self.book));
        }
        self.events.push_back(HostEvent::Joined { identity, agent });
        self.run_groups().map_err(say)
    }

    /// Someone who was in the community before, with an invite (spike 10).
    #[allow(clippy::too_many_arguments)]
    fn on_rejoin(
        &mut self,
        from: PeerId,
        nonce: [u8; 32],
        invite_id: [u8; 16],
        proof: pooch_crypto::Mac,
        identity: IdentityId,
        device: PublicKey,
        sig: Signature,
    ) {
        if !self.device_signed(&from, &nonce, &identity, &device, &sig) {
            return self.refuse_bad_signature(from);
        }
        let store = self.node.store();
        let c = store.community();
        let view = store.membership();
        let genesis = store
            .get(&identity)
            .filter(|g| g.entry().kind == Kind::IDENTITY_GENESIS)
            .map(|g| g.bytes().to_vec());
        let Some(genesis) =
            genesis.filter(|_| view.device_valid_at(&identity, &device, &view.heads()))
        else {
            return self.refuse_device(from, &identity, &device);
        };
        let state = view.state();
        let member = state.is_member(&identity);
        let transcript = JoinTranscript {
            community: c,
            host_peer: self.local.0,
            joiner_peer: from.0,
            challenge: nonce,
            identity_genesis: &genesis,
            key_package: &[],
        };
        let checked = self.book.check(
            &invite_id,
            &transcript,
            &proof,
            &identity,
            member,
            (self.clock)(),
        );
        let made_at = match checked {
            Ok(r) => r.made_at.clone(),
            Err(r) => {
                let (code, words) = (r.code(), r.to_string());
                return self.refuse_session(from, code, &words);
            }
        };
        // A ban holds whatever the invite; an agent stays out with its
        // owner. (`Removed` is what an invite is for.)
        let agent = view
            .identities()
            .agent_of(view.graph(), &identity)
            .is_some();
        let barred = if state.is_banned(&identity) {
            Some(Ended::Banned)
        } else {
            view.stopped_with_owner(&state, &identity)
                .map(|_| Ended::AgentStopped)
        };
        if let Some(e) = barred {
            return self.refuse_session(from, e.code(), e.words());
        }
        if !member {
            if view.removed_since(&identity, &made_at) {
                let r = Refusal::BeforeRemoval;
                return self.refuse_session(from, r.code(), &r.to_string());
            }
            if let Some((code, words)) = self.cant_let_in(identity) {
                return self.refuse_session(from, code, &words);
            }
            if let Err((code, words)) = self
                .add_member(identity)
                .and_then(|()| self.joined(&invite_id, identity, agent))
            {
                return self.refuse_session(from, &code, &words);
            }
        }
        self.welcome(from, identity, device, Vec::new());
    }

    /// Someone who says they have a recovery code (spike 17). The signature
    /// is checked before anything is looked up.
    #[allow(clippy::too_many_arguments)]
    fn on_recover(
        &mut self,
        from: PeerId,
        nonce: [u8; 32],
        key: PublicKey,
        device: PublicKey,
        invite: Option<(InviteId, Mac)>,
        sig: Signature,
    ) {
        let store = self.node.store();
        let c = store.community();
        let t = recover_transcript(&c, &self.local.0, &from.0, &nonce, &device);
        if key.verify(SigAlg::Ed25519, &t, &sig).is_err() {
            return self.refuse_session(
                from,
                "recovery.bad_signature",
                "Your app couldn't prove that it has the recovery code. Update Pooch and try again.",
            );
        }
        let view = store.membership();
        let identity = match view.whose_recovery_key(&key) {
            Some((id, true)) => id,
            // The answer got lost the last time.
            Some((id, false)) if view.recovered_to(&id, &key, &device) => {
                return self.recovered(from, id);
            }
            Some((_, false)) => {
                return self.refuse_session(from, USED_CODE.0, USED_CODE.1);
            }
            None => {
                return self.refuse_session(
                    from,
                    "recovery.unknown",
                    "That recovery code isn't for anybody in this community. Check that it's the code for this one.",
                );
            }
        };
        // The invite of somebody who is in is of no interest: the address
        // in it was.
        let checked = invite.map(|(id, proof)| {
            let t = invite_transcript(c, self.local.0, from.0, nonce, &t);
            let r = self
                .book
                .check(&id, &t, &proof, &identity, false, (self.clock)());
            r.map(|_| id).map_err(|r| (r.code(), r.to_string()))
        });
        let invite = match checked {
            Some(Err((code, words))) if !view.state().is_member(&identity) => {
                // A ban first: no other link would help either.
                return match self.barred(&identity, None) {
                    Some((Ended::Banned, _, words)) => {
                        self.refuse_session(from, Ended::Banned.code(), &words)
                    }
                    _ => self.refuse_session(from, code, &words),
                };
            }
            Some(Ok(id)) => Some(id),
            _ => None,
        };
        if let Some((_, code, words)) = self.barred(&identity, invite.as_ref()) {
            return self.refuse_session(from, code, &words);
        }
        let report = self
            .what_to_cite(&identity)
            .and_then(|cite| {
                let view = self.node.store().membership();
                Report::of(view, identity, &key, cite, self.statement_key)
            })
            .map(|r| r.encode());
        let Some(report) = report else {
            return self.refuse_recovery(from);
        };
        self.sessions.insert(
            from,
            Session::Recovering {
                key,
                identity,
                device,
                since: self.time(),
                invite,
                report,
                part: 0,
            },
        );
        self.hold();
        self.send_part(from);
    }

    fn refuse_recovery(&mut self, from: PeerId) {
        self.refuse_session(
            from,
            "recovery.not_accepted",
            "The community couldn't use that recovery. Nothing was changed. Try again with your code.",
        );
    }

    /// Why `identity` can't come back with a code now, if so: a ban stands
    /// until it is lifted, and somebody who was removed needs an invite
    /// that was made since, exactly like in [`HostCore::on_rejoin`].
    fn barred(
        &self,
        identity: &IdentityId,
        invite: Option<&InviteId>,
    ) -> Option<(Ended, &'static str, String)> {
        let view = self.node.store().membership();
        let state = view.state();
        let of = |e: Ended| Some((e, e.code(), e.words().to_string()));
        if state.is_banned(identity) {
            return of(Ended::Banned);
        }
        if state.is_member(identity) {
            return None;
        }
        let Some(made_at) = invite.and_then(|i| self.book.made_at(i)) else {
            return of(Ended::Removed);
        };
        if view.removed_since(identity, made_at) {
            let r = Refusal::BeforeRemoval;
            return Some((Ended::Removed, r.code(), r.to_string()));
        }
        // (Their code would be used up for nothing.)
        self.cant_let_in(*identity)
            .map(|(code, words)| (Ended::Removed, code, words))
    }

    /// What a recovery of `identity` cites. If that is more than fits into
    /// an entry, because a device scattered them on purpose, the server
    /// ties them together first: its own profile once more, on top of them.
    fn what_to_cite(&mut self, identity: &IdentityId) -> Option<Vec<EntryId>> {
        let view = self.node.store().membership();
        let others = view.recovery_may_see(identity, MAX_OTHERS);
        let mut own = view.recovery_must_see(identity, &others);
        while own.len() > MAX_OWN {
            let mut ties = Vec::new();
            for some in own.chunks(MAX_TIED) {
                ties.push(self.tie(some.to_vec())?);
            }
            own = ties;
        }
        own.extend(others);
        Some(own)
    }

    /// Ties the loose ends of the membership history together if there are
    /// more than [`LOOSE_ENDS`]. Not while this server's own history is
    /// incomplete: it could use a number again that it has used before.
    fn tie_loose_ends(&mut self) {
        while !self.node.lost_something() {
            let heads = self.node.store().membership().heads();
            if heads.len() <= LOOSE_ENDS {
                return;
            }
            for some in heads.chunks(MAX_TIED) {
                if self.tie(some.to_vec()).is_none() {
                    return;
                }
            }
        }
    }

    fn tie(&mut self, parents: Vec<EntryId>) -> Option<EntryId> {
        let store = self.node.store();
        let key = &self.profile.device;
        let seq = next_seq(store, &key.public(), self.profile.config.next_seq);
        let e = tie_entry(store, key, self.identity, seq, parents, now_ms());
        self.profile.config.next_seq = seq + 1;
        self.profile.save_config().ok()?;
        self.node.add_local(e.bytes()).ok()?;
        Some(e.id())
    }

    /// Who is using a recovery code at this moment.
    pub(crate) fn recovering(&self) -> BTreeSet<IdentityId> {
        let sessions = self.sessions.values();
        let who = sessions.filter_map(|s| match s {
            Session::Recovering { identity, .. } => Some(*identity),
            _ => None,
        });
        who.collect()
    }

    /// Holds back, or lets go, what comes in the names of those who are
    /// using a code. Not of somebody who was held back a lot already:
    /// whoever has a copy of a code could otherwise silence the person's
    /// devices for good. They can still recover then; only a device that
    /// signs at that very moment can make them try again.
    fn hold(&mut self) {
        let mut who = self.recovering();
        who.retain(|id| self.held_for.get(id).is_none_or(|n| *n < HOLD_FULL));
        self.node.hold(who);
    }

    /// Counts how long people are held back. Once per tick.
    fn count_holds(&mut self) {
        let now = self.time();
        let passed = now.saturating_sub(self.held_at);
        self.held_at = now;
        for id in self.node.held() {
            *self.held_for.entry(*id).or_default() += HOLD_COST * passed;
        }
        self.held_for.retain(|_, n| {
            *n = n.saturating_sub(passed);
            *n > 0
        });
        self.hold();
    }

    /// Once the membership log changed: somebody who proved a code that
    /// can't speak for anybody any more has nothing left to do here, and
    /// mustn't hold anybody back.
    fn end_recoveries(&mut self) {
        let view = self.node.store().membership();
        let over = self.sessions.iter().filter_map(|(p, s)| match s {
            Session::Recovering {
                key,
                identity,
                device,
                ..
            } if view.recovery_key_open(identity, key) != Some(true) => {
                let done = view.recovered_to(identity, key, device);
                Some((*p, done.then_some(*identity)))
            }
            _ => None,
        });
        let over: Vec<_> = over.collect();
        for (peer, done) in over {
            match done {
                // Their entry came in on another connection.
                Some(identity) => self.recovered(peer, identity),
                None => self.refuse_session(peer, USED_CODE.0, USED_CODE.1),
            }
        }
        self.hold();
    }

    /// The next part of the report, or the last one again.
    fn on_recover_next(&mut self, from: PeerId, want: u32) {
        if let Some(Session::Recovering { part, report, .. }) = self.sessions.get_mut(&from) {
            let parts = report.len().div_ceil(REPORT_PART);
            if want == *part + 1 && (want as usize) < parts {
                *part = want;
            } else if want != *part {
                return;
            }
            self.send_part(from);
        }
    }

    fn send_part(&mut self, to: PeerId) {
        let Some(Session::Recovering { report, part, .. }) = self.sessions.get(&to) else {
            return;
        };
        let mut parts = report.chunks(REPORT_PART).skip(*part as usize);
        let Some(bytes) = parts.next() else {
            return;
        };
        let c = Control::RecoverReport {
            part: *part,
            last: parts.next().is_none(),
            bytes: bytes.to_vec(),
        };
        self.send_control(to, &c);
    }

    /// The entry of someone who proved their code. It is tried on a copy:
    /// what doesn't make the proven device theirs, or hides something they
    /// did, isn't stored.
    fn on_recover_entry(&mut self, from: PeerId, bytes: &[u8]) {
        let Some(Session::Recovering {
            key,
            identity,
            device,
            invite,
            ..
        }) = self.sessions.get(&from)
        else {
            return;
        };
        let (key, identity, device, invite) = (*key, *identity, *device, *invite);
        // Things may have changed since the proof.
        if let Some((_, code, words)) = self.barred(&identity, invite.as_ref()) {
            return self.refuse_session(from, code, &words);
        }
        let store = self.node.store();
        let view = store.membership();
        // The link counts now, not when it was shown: it may have been
        // turned off since, or let in somebody else.
        if let Some(id) = &invite
            && !view.state().is_member(&identity)
            && let Err(r) = self.book.still_open(id, (self.clock)())
        {
            return self.refuse_session(from, r.code(), &r.to_string());
        }
        let entry = SignedEntry::decode(bytes).ok().filter(|e| {
            let f = e.entry();
            f.kind == Kind::IDENTITY_RECOVER
                && f.author == identity
                && f.device == key
                && f.log == store.community()
                && f.community == store.community()
        });
        let good = entry.is_some_and(|e| {
            view.plus([e])
                .is_ok_and(|v| v.device_valid_at(&identity, &device, &v.heads()))
        });
        if !good || self.node.take_in(bytes).is_err() {
            return self.refuse_recovery(from);
        }
        self.events.push_back(HostEvent::Recovered { identity });
        if !self.node.store().membership().state().is_member(&identity)
            && let Some(id) = invite
            && let Err((code, words)) = self
                .add_member(identity)
                .and_then(|()| self.joined(&id, identity, false))
        {
            return self.refuse_session(from, &code, &words);
        }
        self.recovered(from, identity);
    }

    /// Says that the recovery is in. The device signs in like any other
    /// then: whoever still has the used code only knows its key.
    fn recovered(&mut self, from: PeerId, identity: IdentityId) {
        self.send_welcome(from, identity, Vec::new());
        let since = self.tick;
        let appeal = None;
        self.sessions
            .insert(from, Session::Refused { since, appeal });
        self.hold();
    }

    /// A device removes one of its person's devices. No answer: see
    /// [`Control::RemoveDevice`].
    fn on_remove_device(&mut self, from: PeerId, bytes: &[u8]) {
        let Some(Session::Authed { identity, device }) = self.sessions.get(&from) else {
            return;
        };
        let Ok(e) = SignedEntry::decode(bytes) else {
            return self.removal_unread(from);
        };
        let f = e.entry();
        if f.kind == Kind::DEVICE_REMOVE && f.author == *identity && f.device == *device {
            let _ = self.node.take_in(bytes);
        }
    }

    fn removal_unread(&mut self, from: PeerId) {
        if let Some(Session::Authed { identity, .. }) = self.sessions.get(&from)
            && self.unread.insert(from)
        {
            let identity = *identity;
            self.events.push_back(HostEvent::RemovalUnread { identity });
        }
    }

    /// Somebody replaces their recovery code, from one of their devices. No
    /// answer: see [`Control::ReplaceCode`].
    fn on_replace_code(&mut self, from: PeerId, bytes: &[u8]) {
        let Some(Session::Authed { identity, .. }) = self.sessions.get(&from) else {
            return;
        };
        let theirs = SignedEntry::decode(bytes)
            .is_ok_and(|e| e.entry().author == *identity && only_replaces(&e));
        if theirs {
            let _ = self.node.take_in(bytes);
        }
    }

    /// The owner's app says the code is saved. Only the owner's word
    /// counts, and only about their code now.
    fn on_code_saved(&mut self, from: PeerId, key: PublicKey) {
        let store = self.node.store();
        let owner = store.community();
        let by_owner = matches!(self.sessions.get(&from),
            Some(Session::Authed { identity, .. }) if *identity == owner);
        if !by_owner
            || !self.owner_code_missing()
            || !store.membership().recovery_keys_of(&owner).contains(&key)
        {
            return;
        }
        if let Some(h) = self.profile.config.host.as_mut() {
            h.owner_code_saved = Some(pooch_crypto::to_hex(&key.0));
        }
        if self.profile.save_config().is_ok() {
            self.events.push_back(HostEvent::OwnerCodeSaved);
        }
    }

    fn device_signed(
        &self,
        from: &PeerId,
        nonce: &[u8; 32],
        identity: &IdentityId,
        device: &PublicKey,
        sig: &Signature,
    ) -> bool {
        let c = self.node.store().community();
        let t = device_auth_transcript(&c, &self.local.0, &from.0, nonce, identity);
        device.verify(SigAlg::Ed25519, &t, sig).is_ok()
    }

    fn refuse_bad_signature(&mut self, from: PeerId) {
        self.refuse_session(
            from,
            "device.bad_signature",
            "This device couldn't prove who it is. Link it again with `pooch device link`.",
        );
    }

    /// Turns away a device that isn't one of `identity`'s. The caller has
    /// checked that it holds the device key.
    fn refuse_device(&mut self, from: PeerId, identity: &IdentityId, device: &PublicKey) {
        let view = self.node.store().membership();
        if view.device_gone(identity, device) {
            let e = ended(view, &view.state(), identity, device).unwrap_or(Ended::DeviceRemoved);
            return self.refuse_session(from, e.code(), e.words());
        }
        self.refuse_session(
            from,
            "device.unknown",
            "The community doesn't know this device yet. If you just linked it, wait a few seconds and try again.",
        );
    }

    /// Who is signed in, from which endpoint, with which device key.
    pub(crate) fn signed_in(&self) -> impl Iterator<Item = (PeerId, IdentityId, PublicKey)> + '_ {
        self.sessions.iter().filter_map(|(p, s)| match s {
            Session::Authed { identity, device } => Some((*p, *identity, *device)),
            _ => None,
        })
    }

    /// Whether this device of this person still belongs to the community.
    pub(crate) fn is_in(&self, identity: &IdentityId, device: &PublicKey) -> bool {
        let view = self.node.store().membership();
        ended(view, &view.state(), identity, device).is_none()
    }

    /// Ends the sessions of people who are no longer members, of their
    /// agents, and of removed devices (spike 15), once per change to the
    /// membership log (spike 10). They hear why; nothing else reaches them
    /// any more.
    fn end_sessions(&mut self) {
        let view = self.node.store().membership();
        let heads = view.heads();
        if heads == self.checked_at {
            return;
        }
        let state = view.state();
        let out: Vec<(PeerId, IdentityId, PublicKey, Ended)> = self
            .sessions
            .iter()
            .filter_map(|(p, s)| match s {
                Session::Authed { identity, device } => {
                    ended(view, &state, identity, device).map(|e| (*p, *identity, *device, e))
                }
                _ => None,
            })
            .collect();
        self.checked_at = heads;
        self.end_recoveries();
        for (peer, identity, device, why) in out {
            self.forget_session(&peer);
            self.node.peer_gone(peer);
            // Whatever was waiting to go to them, too.
            self.out
                .retain(|o| !matches!(o, Out::Send { to, .. } if *to == peer));
            self.send_control(peer, &refuse(why.code(), why.words()));
            self.shut(peer, identity, device, why);
            self.events.push_back(HostEvent::PutOut { identity, why });
        }
    }

    /// The session is over, but for one `Appeal` if `why` allows it.
    fn shut(&mut self, peer: PeerId, identity: IdentityId, device: PublicKey, why: Ended) {
        self.sessions.insert(
            peer,
            Session::Refused {
                since: self.tick,
                appeal: why.may_appeal().then_some((identity, device)),
            },
        );
    }

    fn authed(&self, peer: &PeerId) -> bool {
        matches!(self.sessions.get(peer), Some(Session::Authed { .. }))
    }

    fn on_device_auth(
        &mut self,
        from: PeerId,
        nonce: [u8; 32],
        identity: IdentityId,
        device: PublicKey,
        sig: Signature,
    ) {
        if !self.device_signed(&from, &nonce, &identity, &device, &sig) {
            return self.refuse_bad_signature(from);
        }
        let view = self.node.store().membership();
        if !view.device_valid_at(&identity, &device, &view.heads()) {
            return self.refuse_device(from, &identity, &device);
        }
        if let Some(e) = ended(view, &view.state(), &identity, &device) {
            self.refuse_session(from, e.code(), e.words());
            return self.shut(from, identity, device, e);
        }
        self.events.push_back(HostEvent::Connected { identity });
        // A device signing in again (or a newly linked one) gets no
        // Welcome here: it publishes its key package through sync and
        // joins from the key log.
        self.welcome(from, identity, device, Vec::new());
    }

    fn persist(&mut self) -> Result<(), CoreError> {
        let new = self.node.take_inserted();
        if !new.is_empty() {
            // The entries before the statements that name them, now or later.
            if let Err(e) = self.profile.persist(&new) {
                self.node.put_back_inserted(new);
                return Err(e);
            }
            let entries: Vec<SignedEntry> = new
                .iter()
                .filter_map(|b| SignedEntry::decode(b).ok())
                .collect();
            self.files.entries_stored(self.node.store(), &entries);
        }
        let changes = self.node.take_statement_changes();
        let any = !changes.is_empty();
        self.profile.persist_statements(changes)?;
        if any {
            self.files.standing_changed();
        }
        self.profile.note_stated(&self.node)
    }
}

impl Core for HostCore {
    fn handle(&mut self, ev: TransportEvent) {
        match ev {
            TransportEvent::PeerUp { peer, .. } => {
                let Ok(nonce) = pooch_crypto::random_bytes::<32>() else {
                    self.out.push_back(Out::Disconnect(peer));
                    return;
                };
                self.sessions.insert(
                    peer,
                    Session::Challenged {
                        nonce,
                        since: self.tick,
                    },
                );
                let c = self.node.store().community();
                // A new person's first entry goes on top of these. It
                // needn't have seen everything, so this always fits, also
                // when they can't be tied together at the moment.
                self.tie_loose_ends();
                let mut heads = self.node.store().heads(&c);
                heads.truncate(pooch_log::CITED);
                self.up_to_date.remove(&peer);
                self.send_control(peer, &Control::Level { level: LEVEL });
                self.send_control(
                    peer,
                    &Control::Challenge {
                        nonce,
                        community: c,
                        heads,
                    },
                );
            }
            TransportEvent::Frame { from, frame } => {
                // What came in just before this may have ended the session
                // it comes from (spike 15).
                self.end_sessions();
                let bytes = frame.as_bytes();
                match bytes.first() {
                    Some(&CH_SYNC) => {
                        if self.authed(&from) {
                            self.node.handle_frame(from, &bytes[1..]);
                        }
                    }
                    Some(&CH_CONTROL) => self.on_control(from, &bytes[1..]),
                    Some(&CH_FILE) => self.on_file(from, &bytes[1..]),
                    Some(&CH_MAIL) => self.on_mail(from, &bytes[1..]),
                    _ => {}
                }
            }
            TransportEvent::PeerGone { peer, reason } => {
                self.forget_session(&peer);
                self.up_to_date.remove(&peer);
                self.unread.remove(&peer);
                self.told_no_room.remove(&peer);
                if matches!(self.sessions.remove(&peer), Some(Session::Authed { .. })) {
                    self.node
                        .handle_event(TransportEvent::PeerGone { peer, reason });
                }
            }
        }
    }

    fn on_tick(&mut self) {
        self.tick += 1;
        // Before anybody hears of them.
        self.tie_loose_ends();
        // Before a statement covers it.
        if let Err(e) = self.tell_mail() {
            self.mail_error = Some(e);
        }
        self.node.tick(self.tick);
        self.count_holds();
        self.group_due = true;
        self.files_due = true;
        let today = self.today();
        if let Some(Err(e)) = self.mail.as_mut().map(|m| m.tick(today)) {
            self.mail_error = Some(e);
        }
        self.state_mail();
        let (tick, time) = (self.tick, self.time());
        let stale: Vec<PeerId> = self
            .sessions
            .iter()
            .filter(|(_, s)| match s {
                Session::Refused { since, .. } => tick > since + REFUSED_LINGER,
                Session::Challenged { since, .. } => tick > since + AUTH_TIMEOUT,
                Session::Recovering { since, .. } => time > since + RECOVER_TIMEOUT,
                Session::Authed { .. } => false,
            })
            .map(|(p, _)| *p)
            .collect();
        for p in stale {
            self.sessions.remove(&p);
            self.forget_session(&p);
            self.out.push_back(Out::Disconnect(p));
        }
    }

    fn room(&mut self, of: &dyn Fn(&PeerId) -> usize) {
        for p in self.sessions.keys() {
            // The other half is for everything that can't wait.
            self.node.room(p, of(p) / 2);
            if let Some(mail) = &mut self.mail {
                mail.has_room(*p, of(p));
            }
        }
    }

    fn drain(&mut self) -> Result<Vec<Out>, CoreError> {
        // However a recovery ended, what waited for it goes on.
        self.hold();
        self.tell_put_back()?;
        self.tell_limited();
        self.tell_no_room();
        self.tell_mail_floods();
        self.tell_room();
        if std::mem::take(&mut self.group_due) {
            self.run_groups()?;
        }
        self.persist()?;
        self.mail_is_stated()?;
        // Before anything goes out: what follows may no longer be for them.
        self.end_sessions();
        // Presence: right away for a change a session made, and every
        // PRESENCE_CHECK ticks for membership changes.
        if !self.presence_new.is_empty()
            || std::mem::take(&mut self.presence_dirty)
            || self.tick.is_multiple_of(PRESENCE_CHECK)
        {
            self.send_presence();
        }
        self.tell_mail()?;
        if let Some(e) = self.mail_error.take() {
            return Err(e);
        }
        let mail = self.mail.as_mut().map(Desk::drain);
        let mail = mail.transpose()?.unwrap_or_default();
        let mut outs: Vec<Out> = self.out.drain(..).collect();
        for (to, m) in mail {
            if self.authed(&to) {
                let bytes = m.to_frame();
                outs.push(Out::Send { to, bytes });
            }
        }
        outs.extend(self.node.take_unsent().into_iter().map(Out::unsent));
        while let Some(o) = self.node.poll_output() {
            match o {
                // Queued before the session ended.
                pooch_sync::Output::Send { to, .. } if !self.authed(&to) => {}
                pooch_sync::Output::Send { to, frame } => {
                    let mut bytes = Vec::with_capacity(frame.len() + 1);
                    bytes.push(CH_SYNC);
                    bytes.extend_from_slice(frame.as_bytes());
                    outs.push(Out::Send { to, bytes });
                }
                pooch_sync::Output::Disconnect { peer, .. } => {
                    self.sessions.remove(&peer);
                    self.forget_session(&peer);
                    outs.push(Out::Disconnect(peer));
                }
            }
        }
        // Files last, so chat goes first within a round.
        if std::mem::take(&mut self.files_due) {
            self.files.tick(self.node.store(), (self.clock)())?;
        }
        while let Some((to, m)) = self.files.next_out() {
            if !self.authed(&to) {
                continue;
            }
            outs.push(Out::Send {
                to,
                bytes: crate::files::frame(&m),
            });
        }
        Ok(outs)
    }
}

/// Reads the server identity from a host profile.
pub fn server_identity(profile: &Profile) -> Option<IdentityId> {
    parse_hash(&profile.config.identity)
}
