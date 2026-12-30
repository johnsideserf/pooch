//! Using a recovery code (spike 17): two connections to the server, the
//! first to see what it would change, the second to do it.
//!
//! Each of them keeps dialling like a join does ([`crate::joining`]) and
//! starts over when the line drops. That is safe at any point: the server
//! says at once if the entry is in already.
//!
//! **The entry is made on the second connection,** from what the server
//! says then, while it holds back whatever else is signed in this person's
//! name. So it cites everything, however busy a thief's device is.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};

use pooch_auth::RecoveryCode;
use pooch_crypto::{PublicKey, SigningKey};
use pooch_invite::{Invite, join_proof};
use pooch_store::files::{Privacy, read_optional, write_atomic};
use pooch_store::paths;
use pooch_transport::{DialInfo, PeerId, TransportEvent};
use pooch_transport_iroh::endpoint_id;
use pooch_wire::body::{IdentityRecover, Role};
use pooch_wire::{EntryId, IdentityId};

use super::{
    Change, ENTRY, NEXT, erase, new_code, only_replaces, read_code, recover_entry, trouble,
    waiting_entry, write_code,
};
use crate::control::{
    CH_CONTROL, Control, Ended, LEVEL, MAX_RECOVER_ENTRY, invite_transcript, recover_transcript,
};
use crate::error::CoreError;
use crate::joining::{LinkScope, Tries, link_scope};
use crate::member::Welcomed;
use crate::profile::{NewKeys, Profile, ServerInfo};
use crate::report::Report;
use crate::setup::{create_member_profile, dial_info};
use crate::{Core, Out};

/// The most a server may send to somebody who recovers. A report is bounded
/// by what the person's own account did ([`crate::report`]) and far smaller.
pub(crate) const REPORT_MAX: usize = 2 * 1024 * 1024;

/// Ticks without an answer before something is asked for again. The
/// connection keeps the order and loses nothing, but the server drops what
/// doesn't fit into its queue.
const ASK_AGAIN: u64 = 40;

const GARBLED: &str = "The community's answer didn't make sense. Nothing was changed.";

/// What the second connection hands in.
struct HandIn {
    /// The key of the next code.
    next: PublicKey,
    /// Where the entry is written down before it goes out.
    dir: PathBuf,
    /// Whom the code spoke for on the first connection.
    identity: IdentityId,
}

/// One connection of somebody who has a code and no device yet.
pub struct Contact {
    key: SigningKey,
    device: PublicKey,
    local: PeerId,
    server: DialInfo,
    /// From where the server can be reached, for the words when it can't.
    scope: LinkScope,
    /// A link that lets somebody who was removed back in.
    invite: Option<Invite>,
    hand_in: Option<HandIn>,
    tries: Tries,
    ticks: u64,
    /// The tick of the last question or answer.
    asked_at: u64,
    /// The furthest any connection got: 1 for being challenged, and one
    /// more for each part of the report.
    progress: u32,
    server_level: u32,
    community: Option<EntryId>,
    parts: Vec<u8>,
    pub(crate) report_max: usize,
    next_part: u32,
    /// The entry, once it has gone out.
    entry: Option<Vec<u8>>,
    out: VecDeque<Out>,
    report: Option<Report>,
    result: Option<Result<(), CoreError>>,
}

impl std::fmt::Debug for Contact {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Contact(..)")
    }
}

impl Contact {
    /// Whether there is an answer.
    pub fn is_done(&self) -> bool {
        self.result.is_some()
    }

    /// Counts up as long as the server gets on with its answer: whoever
    /// waits for it starts the clock again. Dropping the line over and over
    /// doesn't count, so there is an end to it.
    pub fn progress(&self) -> u32 {
        self.progress
    }

    fn refuse(&mut self, code: &str, message: &str) {
        self.result = Some(Err(CoreError::Refused {
            code: code.into(),
            message: message.into(),
        }));
    }

    fn send(&mut self, c: &Control) {
        self.asked_at = self.ticks;
        self.out.push_back(Out::Send {
            to: self.server.peer,
            bytes: c.to_frame(),
        });
    }

    /// Everything about a connection starts over with the next one.
    fn start_over(&mut self) {
        self.server_level = 0;
        self.community = None;
        self.parts.clear();
        self.next_part = 0;
        self.report = None;
        self.entry = None;
        self.out.clear();
    }

    pub(crate) fn on_control(&mut self, c: Control) {
        self.asked_at = self.ticks;
        match c {
            Control::Level { level } => {
                self.server_level = level;
                self.send(&Control::Level { level: LEVEL });
            }
            Control::Challenge { .. } if self.server_level < LEVEL => {
                self.result = Some(Err(crate::member::host_too_old()));
            }
            Control::Challenge {
                nonce, community, ..
            } => {
                let (host, me) = (self.server.peer.0, self.local.0);
                let t = recover_transcript(&community, &host, &me, &nonce, &self.device);
                let invite = self.invite.as_ref().map(|i| {
                    let t = invite_transcript(community, host, me, nonce, &t);
                    (i.secret.id(), join_proof(&i.secret, &t))
                });
                self.community = Some(community);
                self.progress = self.progress.max(1);
                let hello = Control::Recover {
                    key: self.key.public(),
                    device: self.device,
                    invite,
                    sig: self.key.sign(&t),
                };
                self.send(&hello);
            }
            // One that was asked for twice comes twice.
            Control::RecoverReport { part, last, bytes }
                if self.report.is_none()
                    && self.community.is_some()
                    && part == self.next_part =>
            {
                if bytes.is_empty() || self.parts.len() + bytes.len() > self.report_max {
                    return self.refuse("recovery.garbled", GARBLED);
                }
                self.next_part += 1;
                self.progress = self.progress.max(self.next_part + 1);
                self.parts.extend_from_slice(&bytes);
                if last {
                    self.on_report();
                } else {
                    let part = self.next_part;
                    self.send(&Control::RecoverNext { part });
                }
            }
            Control::Welcome { .. } if self.hand_in.is_some() => self.result = Some(Ok(())),
            Control::Welcome { .. } => self.refuse(
                "recovery.done_here",
                "You used that recovery code on this device already, and it worked. Open the community as always. The code itself is worth nothing any more.",
            ),
            Control::Refused { code, message } => {
                self.result = Some(Err(CoreError::Refused { code, message }));
            }
            _ => {}
        }
    }

    fn on_report(&mut self) {
        let bytes = std::mem::take(&mut self.parts);
        let key = self.key.public();
        let community = self.community.unwrap_or_default();
        let good = Report::decode(&bytes).ok();
        let good = good.filter(|r| r.is_for(&community, &key));
        let same = |r: &Report| {
            let of = self.hand_in.as_ref().map(|h| h.identity);
            of.is_none_or(|id| id == r.identity)
        };
        let Some(r) = good.filter(same) else {
            return self.refuse("recovery.garbled", GARBLED);
        };
        if self.hand_in.is_none() {
            self.report = Some(r);
            self.result = Some(Ok(()));
        } else if let Err(e) = self.make_entry(community, r) {
            self.result = Some(Err(e));
        }
    }

    /// Signs the recovery, writes it down and hands it in.
    fn make_entry(&mut self, community: EntryId, r: Report) -> Result<(), CoreError> {
        let Some(h) = &self.hand_in else {
            return Ok(());
        };
        let body = IdentityRecover {
            next: h.next,
            devices: Some(vec![self.device]),
        };
        let e = recover_entry(community, r.identity, &self.key, r.cite.clone(), body);
        if e.bytes().len() > MAX_RECOVER_ENTRY {
            return Err(CoreError::Refused {
                code: "recovery.garbled".into(),
                message: GARBLED.into(),
            });
        }
        // First on disk: once it is out, only the log says what became of it.
        write_atomic(&h.dir.join(ENTRY), e.bytes(), Privacy::OwnerOnly)?;
        self.report = Some(r);
        self.entry = Some(e.bytes().to_vec());
        self.hand_over();
        Ok(())
    }

    fn hand_over(&mut self) {
        if let Some(entry) = self.entry.clone() {
            self.send(&Control::RecoverEntry { entry });
        }
    }

    /// What there is to say at the end, or when nobody waits any longer.
    fn ended(self) -> (Result<(), CoreError>, Option<Report>) {
        let result = self.result;
        let gave_up = || self.tries.gave_up(self.scope);
        (result.unwrap_or_else(|| Err(gave_up())), self.report)
    }
}

impl Core for Contact {
    fn handle(&mut self, ev: TransportEvent) {
        if self.is_done() {
            return;
        }
        match ev {
            TransportEvent::Frame { from, frame } if from == self.server.peer => {
                let b = frame.as_bytes();
                if b.first() == Some(&CH_CONTROL)
                    && let Ok(c) = Control::decode(&b[1..])
                {
                    self.on_control(c);
                }
            }
            TransportEvent::PeerUp { peer, .. } if peer == self.server.peer => {
                self.start_over();
                self.tries.connected();
            }
            // Not the end: the next tick that is due dials again.
            TransportEvent::PeerGone { peer, reason } if peer == self.server.peer => {
                self.start_over();
                self.tries.gone(format!("{reason:?}"));
            }
            _ => {}
        }
    }

    fn on_tick(&mut self) {
        self.ticks += 1;
        if self.is_done() {
            return;
        }
        if self.tries.tick() {
            self.out.push_back(Out::Connect(self.server.clone()));
        } else if self.community.is_some() && self.ticks >= self.asked_at + ASK_AGAIN {
            if self.entry.is_some() {
                self.hand_over();
            } else if self.report.is_none() {
                let part = self.next_part;
                self.send(&Control::RecoverNext { part });
            }
        }
    }

    fn drain(&mut self) -> Result<Vec<Out>, CoreError> {
        Ok(self.out.drain(..).collect())
    }
}

/// A device that won't be yours any more.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OldDevice {
    /// `device-3fa2c1`.
    pub id: String,
    /// When it was added (ms); `None` for the first one.
    pub added: Option<u64>,
}

/// What a recovery means, before it does anything. It changes whose the
/// devices are, and nothing else.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Outlook {
    /// The community's name.
    pub community: String,
    /// Your name there, if you chose one.
    pub name: Option<String>,
    /// Your role; `None` if you were removed. Then you come back as an
    /// ordinary member.
    pub role: Option<Role>,
    /// The devices that go. This one isn't listed.
    pub devices: Vec<OldDevice>,
    /// How many more there are.
    pub more_devices: u32,
    /// What your devices changed in the community, latest first by their
    /// clocks. All of it stays; what you can undo afterwards is in
    /// [`super::MemberCore::my_changes`].
    pub changes: Vec<Change>,
    /// How many more there are.
    pub more_changes: u32,
}

/// A recovery under way.
pub struct Recovery {
    code_key: SigningKey,
    server: ServerInfo,
    invite: Option<Invite>,
    data: PathBuf,
    keys: NewKeys,
    /// This community's profile on this computer, held open (and locked)
    /// meanwhile, if there is one.
    here: Option<Profile>,
    /// [`Recovery::hand_in`] made that profile.
    made: bool,
    /// The key used up by the entry that went out in an earlier try, of
    /// which nobody here knows what became.
    before: Option<PublicKey>,
    /// A replacement of the code is open here. Its next code is used for
    /// this too, so that it is on disk whichever of the two the server
    /// takes.
    replacing: bool,
    report: Option<Report>,
}

impl std::fmt::Debug for Recovery {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Recovery(..)")
    }
}

/// The ID of the community at `server`, if you're in it on this computer.
pub fn community_at(data: &Path, server: &ServerInfo) -> Result<Option<String>, CoreError> {
    for hex in paths::list_communities(data)? {
        let dir = paths::me_dir(data, &hex);
        if let Ok(Some(b)) = read_optional(&dir.join("profile.json"))
            && let Ok(cfg) = serde_json::from_slice::<crate::profile::ProfileConfig>(&b)
            && cfg.server.endpoint == server.endpoint
        {
            return Ok(Some(hex));
        }
    }
    Ok(None)
}

impl Recovery {
    /// Gets ready to use `code` for the community at `server`. Contacts
    /// nobody yet.
    pub fn new(
        data: &Path,
        server: ServerInfo,
        code: &RecoveryCode,
    ) -> Result<Recovery, CoreError> {
        let endpoint = dial_info(&server)?.peer.0;
        let here = community_at(data, &server)?.map(|hex| paths::me_dir(data, &hex));
        let (here, keys) = match here {
            None => (None, NewKeys::generate()?),
            Some(dir) => {
                let (p, _) = Profile::open(&dir)?;
                let keys = p.keys()?;
                (Some(p), keys)
            }
        };
        // (A replacement that is still open is no recovery: the person
        // hasn't said yes to one.)
        let open = match &here {
            Some(p) => waiting_entry(p.dir())?,
            None => None,
        };
        let replacing = open.as_ref().is_some_and(only_replaces);
        let before = open.filter(|_| !replacing).map(|e| e.entry().device);
        Ok(Recovery {
            code_key: code.key_for(&endpoint),
            server,
            invite: None,
            data: data.to_path_buf(),
            keys,
            here,
            made: false,
            before,
            replacing,
            report: None,
        })
    }

    /// With the link in `text`, if it is one: somebody who was removed
    /// needs a new invite to come back, with their code as with a device.
    pub fn invited(mut self, text: &str) -> Recovery {
        self.invite = Invite::from_link(text.trim()).ok();
        self
    }

    /// The profile here, if a recovery went out from it before and nobody
    /// here knows what became of it.
    pub fn unfinished(&self) -> Option<PathBuf> {
        self.before.as_ref()?;
        self.here.as_ref().map(|p| p.dir().to_path_buf())
    }

    /// This device's address key.
    pub fn transport(&self) -> [u8; 32] {
        self.keys.transport
    }

    /// The way to the server.
    pub fn server(&self) -> &ServerInfo {
        &self.server
    }

    fn contact(&self, hand_in: Option<HandIn>) -> Result<Contact, CoreError> {
        Ok(Contact {
            key: self.code_key.duplicate(),
            device: SigningKey::from_seed(self.keys.device).public(),
            local: PeerId(endpoint_id(&self.keys.transport)),
            server: dial_info(&self.server)?,
            scope: link_scope(&self.server),
            invite: self.invite.clone(),
            hand_in,
            tries: Tries::new(),
            ticks: 0,
            asked_at: 0,
            progress: 0,
            server_level: 0,
            community: None,
            parts: Vec::new(),
            report_max: REPORT_MAX,
            next_part: 0,
            entry: None,
            out: VecDeque::new(),
            report: None,
            result: None,
        })
    }

    /// The first connection: proves the code and gets the report.
    pub fn ask(&self) -> Result<Contact, CoreError> {
        self.contact(None)
    }

    /// Takes in what [`Recovery::ask`] brought.
    pub fn answered(&mut self, c: Contact) -> Result<(), CoreError> {
        let (result, report) = c.ended();
        result?;
        let r = report.ok_or(CoreError::Timeout("the community to answer"))?;
        if let Some(p) = &self.here
            && p.config.identity != r.identity.to_hex()
        {
            return Err(trouble(
                "recovery.someone_else",
                "On this computer you're somebody else in that community: you joined it again.",
                "Use your code in another data folder (--data-dir).",
            ));
        }
        self.report = Some(r);
        Ok(())
    }

    fn known(&self) -> Result<&Report, CoreError> {
        self.report
            .as_ref()
            .ok_or(CoreError::Timeout("the community to answer"))
    }

    /// What will change, and what your devices did.
    pub fn outlook(&self) -> Result<Outlook, CoreError> {
        let r = self.known()?;
        let me = SigningKey::from_seed(self.keys.device).public();
        Ok(Outlook {
            community: crate::setup::community_name(&r.genesis),
            name: r.name.clone(),
            role: r.role,
            devices: r.old_devices(&me),
            more_devices: r.more_devices,
            changes: r.lines(),
            more_changes: r.more_changes,
        })
    }

    /// Gets this device ready and returns the second connection, which
    /// signs the entry and hands it in. The next code is on disk after
    /// this, and nothing was sent.
    pub fn hand_in(&mut self, device_name: &str) -> Result<Contact, CoreError> {
        let r = self.known()?.clone();
        if self.before.is_some_and(|key| key != self.code_key.public()) {
            // Its next code may be the only one that counts now.
            return Err(trouble(
                "recovery.unsettled",
                "Another code was used on this computer before, and it isn't settled yet if that worked.",
                "Use this one in another data folder (--data-dir).",
            ));
        }
        if self.here.is_none() {
            let community = pooch_crypto::hash_blake3(&r.genesis);
            let dir = paths::me_dir(&self.data, &community.to_hex());
            let mut server = self.server.clone();
            server.statement_key = pooch_crypto::to_hex(&r.statement_key.0);
            let welcomed = Welcomed {
                genesis: r.genesis.clone(),
                statement_key: r.statement_key,
                identity: r.identity,
                identity_genesis: None,
                key_package: None,
                group_state: None,
                mls_welcome_ok: false,
                recovery: None,
            };
            let made =
                create_member_profile(&dir, &welcomed, server, self.keys, device_name, None)?;
            self.here = Some(made.0);
            self.made = true;
        }
        let dir = self.dir()?;
        let kept = if self.before.is_some() || self.replacing {
            read_code(&dir, NEXT)?
        } else {
            None
        };
        let next = match kept {
            // It may be the one that counts already.
            Some(c) => c,
            None => {
                let c = new_code()?;
                write_code(&dir, NEXT, &c)?;
                c
            }
        };
        self.second(&next, dir, r.identity)
    }

    fn dir(&self) -> Result<PathBuf, CoreError> {
        let here = self.here.as_ref().map(|p| p.dir().to_path_buf());
        here.ok_or(CoreError::Timeout("the community to answer"))
    }

    fn second(
        &self,
        next: &RecoveryCode,
        dir: PathBuf,
        identity: IdentityId,
    ) -> Result<Contact, CoreError> {
        let endpoint = dial_info(&self.server)?.peer.0;
        let next = next.key_for(&endpoint).public();
        let h = HandIn {
            next,
            dir,
            identity,
        };
        self.contact(Some(h))
    }

    /// The second connection again, after a try that got no answer: it
    /// finds out if the entry arrived, and if not, hands in another one
    /// with the same next code. `None` if there was no such try with this
    /// code.
    pub fn again(&self) -> Result<Option<Contact>, CoreError> {
        if self.before != Some(self.code_key.public()) {
            return Ok(None);
        }
        let (Some(p), Ok(dir)) = (&self.here, self.dir()) else {
            return Ok(None);
        };
        let Some(next) = read_code(&dir, NEXT)? else {
            return Ok(None);
        };
        let identity = p.config.identity_id()?;
        self.second(&next, dir, identity).map(Some)
    }

    /// Takes in the answer to [`Recovery::hand_in`]. If it went well: the
    /// profile to open, which signs in as an ordinary device.
    ///
    /// If it didn't, and no entry ever went out from here, this computer is
    /// as it was. If one did, everything stays, whatever the server said:
    /// it may have taken the entry, and then the next code is the only one.
    pub fn finish(mut self, c: Contact) -> Result<PathBuf, CoreError> {
        let mut p = self
            .here
            .take()
            .ok_or(CoreError::Timeout("the community to answer"))?;
        let dir = p.dir().to_path_buf();
        let out = dir.join(ENTRY).exists();
        if let (Err(e), _) = c.ended() {
            if !out {
                erase(&dir, NEXT)?;
                if self.made {
                    drop(p);
                    let _ = std::fs::remove_dir_all(&dir);
                }
            }
            return Err(match e {
                // The code is right, so it says so to the person only.
                CoreError::Refused { code, message } if code == Ended::Removed.code() => {
                    CoreError::Refused {
                        code,
                        message: format!("{message} Use your code together with that link."),
                    }
                }
                e => e,
            });
        }
        // It may have been told that it is out.
        p.config.ended = None;
        p.config.server.relays = self.server.relays.clone();
        p.config.server.direct = self.server.direct.clone();
        p.save_config()?;
        Ok(dir)
    }
}
