//! Recovery codes in a profile (spike 17): made with the identity, kept on
//! this device until you saved it, and how to use one.
//!
//! The rules everybody applies are in `pooch-identity`. Here is what one
//! device does:
//!
//! - **The code is made when you start or join a community,** because its
//!   public half goes into your first entry and can't be added later.
//! - **It waits on this device** in [`FILE`], next to the device key and as
//!   well protected (0600 on Unix, not encrypted), until you say you saved
//!   it ([`MemberCore::confirm_code`]) or don't want it
//!   ([`MemberCore::skip_code`]). Then it is overwritten and deleted. Until
//!   then, whoever takes this device takes the code with it.
//! - **Using it** ([`Recovery`]) takes the code and the way to the server:
//!   its address, or any invite link to the community, also an expired one.
//!   The server learns who you are when you prove that you have the code,
//!   and says what your devices did (`crate::report`). You decide, and
//!   only then is anything signed.
//! - **The next code is on disk before anything that names it goes out,**
//!   and it is erased only when this device's own log shows that another
//!   entry used the old one. What a server says is never enough: it might
//!   have taken the entry all the same.
//! - **Nothing here prints a code,** in an error or otherwise. The caller
//!   shows it once.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use pooch_auth::{CODE_GROUPS as GROUPS, CommunityState, MembershipView, RecoveryCode};
/// For whoever holds a code as text for a moment.
pub use pooch_crypto::wipe;
use pooch_crypto::{PublicKey, SigningKey, random_bytes};
use pooch_invite::{Invite, IrohDial};
use pooch_store::ProfileLock;
use pooch_store::files::{Privacy, read_optional, write_atomic};
use pooch_wire::body::{
    AgentFlag, Ban, Body, ChannelMembers, ChannelSet, IdentityRecover, MemberRemove, ProfileSet,
    RoleSet, Unban,
};
use pooch_wire::{CommunityId, Entry, EntryId, IdentityId, Kind, SignedEntry};
use serde::{Deserialize, Serialize};

use crate::control::Control;
use crate::devices::TRY_AGAIN;
use crate::entries::now_ms;
use crate::error::CoreError;
use crate::member::{AuthState, MemberCore};
use crate::profile::{Profile, ProfileKind, ServerInfo, parse_hex32};
use crate::setup::server_info_from;

mod using;

#[cfg(test)]
pub(crate) use using::REPORT_MAX;
pub use using::{Contact, OldDevice, Outlook, Recovery, community_at};

/// The code that waits to be saved: 16 bytes.
pub const FILE: &str = "recovery-code.waiting";
/// The next code, while the entry that names it is on its way.
const NEXT: &str = "recovery-code.next";
/// What the doctor looks after: nobody else on this computer may read it.
pub(crate) const SECRETS: [&str; 2] = [FILE, NEXT];
/// That entry. It is here from just before it goes out until this device's
/// log says what became of it. Not secret.
const ENTRY: &str = "recovery-entry.waiting";
/// What an address written down starts with.
const ADDRESS: &str = "pooch-at:";

/// What this device knows about your code. In `profile.json`; the key is
/// public.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CodeNote {
    /// You said you saved the code with this recovery key (hex).
    Saved(String),
    /// You didn't want one: the code with this key was deleted unseen.
    Skipped(String),
}

/// Where you stand with your recovery code in a community.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CodeStatus {
    /// This is an agent: they have none.
    None,
    /// It waits on this device for you to save it.
    Waiting,
    /// You joined or used your code here, and this device hasn't caught up
    /// with the community since. The new one is on it, and can be shown then.
    OnItsWay,
    /// You said here that you saved it.
    Saved,
    /// You said here that you don't want it. There won't be another.
    Skipped,
    /// There is one, but it was made on another device, or replaced there.
    /// This one can't say whether you saved it.
    Elsewhere,
}

/// What became of the last replacement of your code that was asked for on
/// this device ([`MemberCore::replace_code`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CodeReplacement {
    /// None was asked for since Pooch was started, and none is open.
    None,
    /// The community hasn't taken it yet. **The old code is the one that
    /// works,** and there is no new one to show.
    Waiting,
    /// The community has taken it. The old code is worth nothing, and the
    /// new one waits to be saved.
    Taken,
    /// It came to nothing: the old code was used or replaced somewhere else
    /// first. The one made here was never valid and is deleted, and nothing
    /// else changed.
    Refused,
}

/// See [`CodeReplacement`].
#[derive(Debug, Default)]
pub(crate) struct Replacement {
    /// The entry, as long as this device's log doesn't say what became of
    /// it.
    pub(crate) entry: Option<Vec<u8>>,
    /// Whether the last one in this run was taken.
    taken: Option<bool>,
}

impl Replacement {
    /// One that an earlier run left open.
    pub(crate) fn open(dir: &Path) -> Replacement {
        // (A file that can't be read is reported when the code is asked
        // about.)
        let entry = waiting_entry(dir).ok().flatten().filter(only_replaces);
        Replacement {
            entry: entry.map(|e| e.bytes().to_vec()),
            taken: None,
        }
    }

    fn is_over(&mut self, taken: bool) {
        if self.entry.take().is_some() {
            self.taken = Some(taken);
        }
    }
}

/// Whether `e` gives somebody a new code and leaves their devices alone.
pub(crate) fn only_replaces(e: &SignedEntry) -> bool {
    let f = e.entry();
    f.kind == Kind::IDENTITY_RECOVER
        && matches!(Body::decode(f.kind, &f.body), Ok(Body::IdentityRecover(b)) if b.devices.is_none())
}

/// Something your devices did in the community.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    /// The entry.
    pub id: EntryId,
    /// When, by that device's clock (ms). It can be wrong or lie.
    pub when: u64,
    /// `device-3fa2c1`.
    pub by: String,
    /// In plain words.
    pub what: String,
}

/// Whether something your devices did can be undone, with the role you have
/// now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Undo {
    /// Yes ([`MemberCore::undo`]).
    Can,
    /// It isn't so any more: somebody changed it since.
    Changed,
    /// Not with your role, and why.
    NotYou(String),
    /// Nothing does the opposite. What there is instead.
    Never(&'static str),
}

fn cannot(what: &str, next: &'static str) -> CoreError {
    CoreError::Cannot(what.into(), next)
}

/// The same with a code of its own, for what an app has its own words for.
fn trouble(code: &'static str, what: &str, next: &'static str) -> CoreError {
    CoreError::Recovery(code, what.into(), next)
}

fn write_code(dir: &Path, name: &str, code: &RecoveryCode) -> Result<(), CoreError> {
    write_atomic(&dir.join(name), code.as_bytes(), Privacy::OwnerOnly)?;
    Ok(())
}

fn read_code(dir: &Path, name: &str) -> Result<Option<RecoveryCode>, CoreError> {
    let path = dir.join(name);
    let Some(mut b) = read_optional(&path)? else {
        return Ok(None);
    };
    let bytes = <[u8; 16]>::try_from(b.as_slice());
    wipe(&mut b);
    match bytes {
        Ok(mut s) => {
            let code = RecoveryCode::from_bytes(s);
            wipe(&mut s);
            Ok(Some(code))
        }
        Err(_) => Err(CoreError::corrupt(&path, "length")),
    }
}

fn erase(dir: &Path, name: &str) -> Result<(), CoreError> {
    erase_file(&dir.join(name))
}

/// Overwrites and deletes a file with a code in it. Overwriting is the best
/// a program can do: a disk may keep the old bytes somewhere all the same.
pub(crate) fn erase_file(path: &Path) -> Result<(), CoreError> {
    let io = |e: std::io::Error| CoreError::corrupt(path, &e.to_string());
    match std::fs::OpenOptions::new().write(true).open(path) {
        Ok(mut f) => {
            let len = f.metadata().map_err(io)?.len();
            let mut zeros = std::io::Read::take(std::io::repeat(0), len);
            std::io::copy(&mut zeros, &mut f)
                .and_then(|_| f.sync_all())
                .map_err(io)?;
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(io(e)),
    }
    std::fs::remove_file(path).map_err(io)
}

fn forget(dir: &Path, name: &str) {
    // Not secret; if it stays, the next look takes care of it.
    let _ = std::fs::remove_file(dir.join(name));
}

/// The recovery or replacement that went out from here and of which the
/// log here doesn't say yet what became.
fn waiting_entry(dir: &Path) -> Result<Option<SignedEntry>, CoreError> {
    let path = dir.join(ENTRY);
    let Some(b) = read_optional(&path)? else {
        return Ok(None);
    };
    let e = SignedEntry::decode(&b);
    e.map(Some)
        .map_err(|e| CoreError::corrupt(&path, &e.to_string()))
}

/// Makes a code for a new identity in the community at `server`.
pub(crate) fn new_code() -> Result<RecoveryCode, CoreError> {
    RecoveryCode::generate().map_err(|_| CoreError::NoRandomness)
}

/// Leaves a new identity's code in the profile that is being made in `dir`,
/// to be saved. Without a code: takes away one that a try broken off
/// earlier left there, because it is somebody else's. The caller holds the
/// profile's lock.
pub(crate) fn keep_waiting(dir: &Path, code: Option<&RecoveryCode>) -> Result<(), CoreError> {
    match code {
        Some(code) => write_code(dir, FILE, code),
        None => erase(dir, FILE),
    }
}

/// Erases a code in `dir` if there is no profile that it belongs to: Pooch
/// stopped while it was making one, and the join came to nothing after all.
pub(crate) fn erase_unused(dir: &Path) {
    // Whoever is making the profile at this moment holds the lock.
    if dir.join(FILE).exists()
        && let Ok(_lock) = ProfileLock::acquire(dir)
        && !dir.join("profile.json").exists()
    {
        let _ = erase(dir, FILE);
    }
}

/// Whether two different groups of the code were given back right.
fn check_answers(code: &RecoveryCode, answers: &[(usize, &str)]) -> Result<(), CoreError> {
    let text = code.text();
    let asked: BTreeSet<usize> = answers.iter().map(|(n, _)| *n).collect();
    if asked.len() < 2 || !answers.iter().all(|(n, typed)| text.group_is(*n, typed)) {
        return Err(trouble(
            "recovery.wrong_parts",
            "That isn't what the code says. Nothing was changed: the code still waits on this device.",
            "Look at what you wrote down, and try `pooch recovery save` again.",
        ));
    }
    Ok(())
}

/// The code of a community's owner that was just created here.
pub(crate) fn new_owners_code(me_dir: &Path) -> Result<RecoveryCode, CoreError> {
    read_code(me_dir, FILE)?.ok_or_else(|| cannot("There is no recovery code to save here.", LOOK))
}

/// The same as [`MemberCore::confirm_code`] for a community that isn't
/// running.
pub(crate) fn note_saved(
    me_dir: &Path,
    host_dir: &Path,
    answers: &[(usize, &str)],
) -> Result<(), CoreError> {
    let code = new_owners_code(me_dir)?;
    check_answers(&code, answers)?;
    let (mut me, _) = Profile::open(me_dir)?;
    let key = pooch_crypto::to_hex(&me.recovery_key(&code)?.public().0);
    let (mut host, _) = Profile::open(host_dir)?;
    if let Some(h) = host.config.host.as_mut() {
        h.owner_code_saved = Some(key.clone());
    }
    host.save_config()?;
    me.config.recovery = Some(CodeNote::Saved(key));
    me.save_config()?;
    erase(me_dir, FILE)
}

const LOOK: &str = "See where you stand with `pooch recovery status`.";

/// The address of a community's server, to write down next to the code. It
/// says nothing about you, and isn't secret: it is part of every invite
/// link. It doesn't let anybody in.
pub fn address_text(s: &ServerInfo) -> String {
    let mut parts = vec![s.endpoint.clone()];
    parts.extend(s.relays.iter().cloned());
    parts.extend(s.direct.iter().cloned());
    format!("{ADDRESS}{}", parts.join(","))
}

/// The address in the member profile at `me_dir`, without opening it.
pub fn address_in(me_dir: &Path) -> Result<String, CoreError> {
    Ok(address_text(&crate::profile::read_config(me_dir)?.server))
}

/// Reads such an address, or any invite link to the community. An expired
/// or used one is fine: only the address in it counts.
pub fn read_address(text: &str) -> Result<ServerInfo, CoreError> {
    let text = text.trim();
    let Some(rest) = text.strip_prefix(ADDRESS) else {
        let invite = Invite::from_link(text)?;
        let dial: &IrohDial = invite
            .iroh()
            .ok_or(pooch_invite::InviteError::NoUsableTransport)?;
        return Ok(server_info_from(dial, &PublicKey([0; 32])));
    };
    let mut parts = rest.split(',').map(str::trim).filter(|p| !p.is_empty());
    let endpoint = parts.next().and_then(parse_hex32).ok_or_else(|| {
        trouble(
            "recovery.bad_address",
            "That isn't a whole community address.",
            "Type it again as you wrote it down, or use any invite link to the community.",
        )
    })?;
    let (relays, direct) = parts.map(String::from).partition(|p| p.contains("://"));
    Ok(ServerInfo {
        endpoint: pooch_crypto::to_hex(&endpoint),
        relays,
        direct,
        statement_key: pooch_crypto::to_hex(&[0; 32]),
    })
}

impl Profile {
    /// The key `code` makes in this community.
    fn recovery_key(&self, code: &RecoveryCode) -> Result<SigningKey, CoreError> {
        let server = parse_hex32(&self.config.server.endpoint)
            .ok_or_else(|| CoreError::corrupt("profile.json", "server endpoint"))?;
        Ok(code.key_for(&server))
    }
}

pub(crate) fn recover_entry(
    community: CommunityId,
    identity: IdentityId,
    key: &SigningKey,
    parents: Vec<EntryId>,
    body: IdentityRecover,
) -> SignedEntry {
    Entry {
        community,
        log: community,
        kind: Kind::IDENTITY_RECOVER,
        author: identity,
        // A recovery key signs one entry in its life. (Another one only if
        // the first got lost on the way; the server takes one.)
        seq: 1,
        parents,
        ts: now_ms(),
        body: Body::IdentityRecover(body).encode(),
        ..Entry::default()
    }
    .sign(key)
}

impl MemberCore {
    fn my_recovery_keys(&self) -> Vec<PublicKey> {
        self.store().membership().recovery_keys_of(&self.identity())
    }

    /// Settles what an earlier run or another device left open: a next code
    /// whose entry arrived becomes the code to save, and one that is of no
    /// use any more is deleted.
    pub(crate) fn settle_codes(&mut self) -> Result<(), CoreError> {
        if self.profile.config.kind != ProfileKind::Member {
            return Ok(());
        }
        let dir = self.profile.dir().to_path_buf();
        let keys = self.my_recovery_keys();
        if keys.is_empty() {
            // This device hasn't caught up yet.
            return Ok(());
        }
        let me = self.identity();
        if let Some(next) = read_code(&dir, NEXT)? {
            let key = self.profile.recovery_key(&next)?.public();
            // Of the code that was used here, the log says one of three
            // things: this entry used it, another one did, or none. Only
            // the second makes the next one worthless.
            let other_was_faster = match waiting_entry(&dir)? {
                None => true,
                Some(e) => {
                    let view = self.store().membership();
                    view.recovery_key_open(&me, &e.entry().device) == Some(false)
                }
            };
            if keys.contains(&key) {
                write_code(&dir, FILE, &next)?;
                self.profile.config.recovery = None;
                self.profile.save_config()?;
                erase(&dir, NEXT)?;
                forget(&dir, ENTRY);
                self.replacement.is_over(true);
            } else if other_was_faster {
                erase(&dir, NEXT)?;
                forget(&dir, ENTRY);
                self.replacement.is_over(false);
            }
        }
        // One that is saved, or was used or replaced since, has no business
        // here. One this device's log doesn't know is left alone: the log
        // may be behind, and then this may be the only copy.
        if let Some(c) = read_code(&dir, FILE)? {
            let key = self.profile.recovery_key(&c)?.public();
            let known = self.store().membership().recovery_key_open(&me, &key);
            let used = known == Some(false);
            if used || (known.is_some() && self.profile.config.recovery.is_some()) {
                erase(&dir, FILE)?;
            }
        }
        Ok(())
    }

    /// The code that waits here, if it is the one that counts.
    fn waiting_code(&self) -> Result<Option<RecoveryCode>, CoreError> {
        let Some(c) = read_code(self.profile.dir(), FILE)? else {
            return Ok(None);
        };
        let key = self.profile.recovery_key(&c)?.public();
        Ok(self.my_recovery_keys().contains(&key).then_some(c))
    }

    /// Whether a recovery went out from here that this device's log doesn't
    /// have: the server never got it, or this device isn't caught up.
    pub fn recovery_open(&mut self) -> Result<bool, CoreError> {
        self.settle_codes()?;
        Ok(self.profile.dir().join(ENTRY).exists())
    }

    /// Where you stand with your recovery code here.
    pub fn code_status(&mut self) -> Result<CodeStatus, CoreError> {
        if self.profile.config.kind != ProfileKind::Member {
            return Ok(CodeStatus::None);
        }
        let open = self.recovery_open()?;
        if self.waiting_code()?.is_some() {
            return Ok(CodeStatus::Waiting);
        }
        let keys = self.my_recovery_keys();
        let mine = |k: &String| keys.iter().any(|x| pooch_crypto::to_hex(&x.0) == *k);
        Ok(match &self.profile.config.recovery {
            Some(CodeNote::Saved(k)) if mine(k) => CodeStatus::Saved,
            Some(CodeNote::Skipped(k)) if mine(k) => CodeStatus::Skipped,
            // (A replacement says so itself, and the old code goes on.)
            _ if open && self.replacement.entry.is_none() => CodeStatus::OnItsWay,
            _ if self.code_ahead_of_log()? => CodeStatus::OnItsWay,
            _ => CodeStatus::Elsewhere,
        })
    }

    /// Whether a code is here that this device's log doesn't know yet, as
    /// right after joining.
    fn code_ahead_of_log(&self) -> Result<bool, CoreError> {
        let Some(c) = read_code(self.profile.dir(), FILE)? else {
            return Ok(false);
        };
        let key = self.profile.recovery_key(&c)?.public();
        let view = self.store().membership();
        Ok(view.recovery_key_open(&self.identity(), &key).is_none())
    }

    /// Whether you are this community's owner, who must save a code before
    /// inviting anybody.
    pub fn is_owner(&self) -> bool {
        self.identity() == self.store().community()
    }

    /// The code that waits to be saved, to show it once. For nobody but the
    /// person in front of this device.
    pub fn code_to_save(&mut self) -> Result<RecoveryCode, CoreError> {
        match self.code_status()? {
            CodeStatus::Waiting => {}
            CodeStatus::None => {
                return Err(cannot(
                    "An agent has no recovery code.",
                    "Its owner can set up another agent.",
                ));
            }
            CodeStatus::OnItsWay => {
                return Err(cannot(
                    "Your new recovery code is on this device, but it hasn't caught up with the community yet.",
                    "Leave Pooch running until it has, then try `pooch recovery save` again.",
                ));
            }
            CodeStatus::Saved => {
                return Err(cannot(
                    "You saved your recovery code already, and it isn't kept on this device any more.",
                    "If you lost it but still have it somewhere, replace it with `pooch recovery replace`.",
                ));
            }
            CodeStatus::Skipped => {
                return Err(cannot(
                    "You chose to go without a recovery code here. It was deleted, and there can't be another.",
                    "Keep more than one device linked (`pooch device add`).",
                ));
            }
            CodeStatus::Elsewhere => {
                return Err(cannot(
                    "Your recovery code isn't on this device.",
                    "Run `pooch recovery save` on the device you joined with.",
                ));
            }
        }
        self.waiting_code()?
            .ok_or_else(|| cannot("There is no recovery code to save here.", LOOK))
    }

    /// The address to write down next to the code. For somebody who serves
    /// the community on this computer, the one its invite links have.
    pub fn address_to_write_down(&self) -> String {
        let server = &self.profile.config.server;
        let host = self.profile.dir().parent().map(|d| d.join("host"));
        let from_links = host
            .and_then(|d| read_optional(&d.join("profile.json")).ok().flatten())
            .and_then(|b| serde_json::from_slice::<crate::profile::ProfileConfig>(&b).ok())
            .and_then(|c| c.host?.reachable_at)
            .filter(|s| s.endpoint == server.endpoint);
        address_text(from_links.as_ref().unwrap_or(server))
    }

    /// Two groups of the code (from 0) to ask back, picked at random.
    pub fn code_questions() -> Result<[usize; 2], CoreError> {
        let [a, b] = random_bytes::<2>().map_err(|_| CoreError::NoRandomness)?;
        let a = usize::from(a) % GROUPS;
        let b = (a + 1 + usize::from(b) % (GROUPS - 1)) % GROUPS;
        Ok([a.min(b), a.max(b)])
    }

    /// You saved the code, and prove it with two of its groups. From here
    /// on it isn't on this device any more.
    pub fn confirm_code(&mut self, answers: &[(usize, &str)]) -> Result<(), CoreError> {
        let code = self.code_to_save()?;
        check_answers(&code, answers)?;
        let key = self.profile.recovery_key(&code)?.public();
        let note = CodeNote::Saved(pooch_crypto::to_hex(&key.0));
        self.profile.config.recovery = Some(note);
        self.profile.save_config()?;
        erase(self.profile.dir(), FILE)?;
        self.tell_code_saved();
        if self.is_owner() {
            // For its answer: `code_heard`.
            self.send_presence();
        }
        Ok(())
    }

    /// You don't want a code: it is deleted, and nobody will ever have one
    /// for you here. The owner can't do without.
    pub fn skip_code(&mut self) -> Result<(), CoreError> {
        if self.is_owner() {
            return Err(cannot(
                "You're the owner. If you lost your devices without a recovery code, nobody could run this community any more, so you can't go without one.",
                "Save it with `pooch recovery save`.",
            ));
        }
        let code = self.code_to_save()?;
        let key = self.profile.recovery_key(&code)?.public();
        let note = CodeNote::Skipped(pooch_crypto::to_hex(&key.0));
        self.profile.config.recovery = Some(note);
        self.profile.save_config()?;
        erase(self.profile.dir(), FILE)
    }

    /// Tells the server, if you're the owner, that the code is saved, so it
    /// makes invite links. Nobody else's app says anything about codes.
    pub(crate) fn tell_code_saved(&mut self) {
        if !self.is_owner() {
            return;
        }
        if let Some(CodeNote::Saved(k)) = &self.profile.config.recovery
            && let Some(k) = parse_hex32(k)
        {
            self.send_control(&Control::CodeSaved { key: PublicKey(k) });
        }
    }

    /// Replaces your code with a new one, using the old one. Your devices
    /// stay as they are.
    ///
    /// **This is a request to the server,** like the removal of a device
    /// ([`crate::devices`]): the entry is kept beside the next code and
    /// handed over again every second until this device's log says what
    /// became of it ([`MemberCore::code_replacement`]). Until then the old
    /// code is the one that works. Nothing is stored in the log here before
    /// that, so if the code was used or replaced elsewhere meanwhile, that
    /// costs nothing.
    pub fn replace_code(&mut self, old: &RecoveryCode) -> Result<EntryId, CoreError> {
        self.check_in()?;
        // So that the answer comes while the person is there.
        if self.auth() != &AuthState::Ready {
            return Err(trouble(
                "recovery.offline",
                "A recovery code can only be replaced while you're connected to the community.",
                "Try again when you are.",
            ));
        }
        if self.recovery_open()? {
            if self.replacement.entry.is_some() {
                return Err(trouble(
                    "recovery.waiting",
                    "You asked for a new recovery code already, and the community hasn't taken it yet. Until then your old one is the one that works.",
                    LOOK,
                ));
            }
            return Err(self
                .code_to_save()
                .err()
                .unwrap_or_else(|| cannot("A recovery is still on its way.", LOOK)));
        }
        let keys = self.my_recovery_keys();
        let key = self.profile.recovery_key(old)?;
        if !keys.contains(&key.public()) {
            return Err(trouble(
                "recovery.not_current",
                "That isn't your current recovery code in this community.",
                "Check that it is the newest one you wrote down, and the one for this community.",
            ));
        }
        self.tie_loose_ends()?;
        let next = new_code()?;
        let dir = self.profile.dir().to_path_buf();
        let c = self.store().community();
        let body = IdentityRecover {
            next: self.profile.recovery_key(&next)?.public(),
            devices: None,
        };
        let e = recover_entry(c, self.identity(), &key, self.store().heads(&c), body);
        // Both on disk before anything goes out, the code first.
        write_code(&dir, NEXT, &next)?;
        write_atomic(&dir.join(ENTRY), e.bytes(), Privacy::OwnerOnly)?;
        self.replacement = Replacement {
            entry: Some(e.bytes().to_vec()),
            taken: None,
        };
        self.hand_in_replacement();
        Ok(e.id())
    }

    /// What became of the last [`MemberCore::replace_code`].
    pub fn code_replacement(&mut self) -> Result<CodeReplacement, CoreError> {
        self.settle_codes()?;
        Ok(self.replacement_so_far())
    }

    /// The same as last seen, without looking at the disk: for an app that
    /// asks after everything that happens.
    pub fn replacement_so_far(&self) -> CodeReplacement {
        match (&self.replacement.entry, self.replacement.taken) {
            (Some(_), _) => CodeReplacement::Waiting,
            (None, Some(true)) => CodeReplacement::Taken,
            (None, Some(false)) => CodeReplacement::Refused,
            (None, None) => CodeReplacement::None,
        }
    }

    /// Every second: looks what became of a replacement, and asks for it
    /// again if nothing did.
    pub(crate) fn run_replacement(&mut self, tick: u64) -> Result<(), CoreError> {
        if self.replacement.entry.is_some() && tick.is_multiple_of(TRY_AGAIN) {
            self.settle_codes()?;
            self.hand_in_replacement();
        }
        Ok(())
    }

    fn hand_in_replacement(&mut self) {
        if self.auth() == &AuthState::Ready
            && let Some(entry) = self.replacement.entry.clone()
        {
            self.send_control(&Control::ReplaceCode { entry });
        }
    }

    // ------------------------------------------- what your devices changed

    /// What your devices changed in this community, latest first by their
    /// clocks, each with whether you can undo it. From this device's own
    /// log: nobody's word is needed.
    pub fn my_changes(&self) -> Vec<(Change, Undo)> {
        let view = self.store().membership();
        let me = self.identity();
        let changes = crate::report::changes(view, &me);
        let mut all: BTreeSet<PublicKey> = changes.iter().map(|t| t.device).collect();
        all.extend(view.devices_of(&me).into_iter().map(|(d, _)| d));
        let changes = crate::report::lines(&changes, &all);
        // The same for all of them, so that a long list doesn't take long.
        let state = view.state();
        let entries: BTreeMap<EntryId, &SignedEntry> =
            view.entries().iter().map(|e| (e.id(), e)).collect();
        let undo = |c: &Change| match entries.get(&c.id) {
            Some(e) => match opposite(view, &state, e) {
                Ok(body) => match self.check_membership(&body) {
                    Ok(()) => Undo::Can,
                    Err(e) => Undo::NotYou(e.to_string()),
                },
                Err(u) => u,
            },
            None => Undo::Changed,
        };
        let changes = changes.into_iter().map(|c| {
            let u = undo(&c);
            (c, u)
        });
        changes.collect()
    }

    /// Undoes something your devices did ([`MemberCore::my_changes`]): the
    /// ordinary action that does the opposite, signed by this device now,
    /// with the role you have now.
    pub fn undo(&mut self, change: &EntryId) -> Result<EntryId, CoreError> {
        let view = self.store().membership();
        let e = self
            .store()
            .get(change)
            .filter(|e| e.entry().author == self.identity() && view.is_effective(change));
        let Some(e) = e else {
            return Err(cannot(
                "None of your devices did that, or it doesn't count.",
                "See the list with `pooch recovery review`.",
            ));
        };
        match opposite(view, &view.state(), e) {
            Ok(body) => {
                self.check_membership(&body)?;
                self.sign_and_add(None, &body)
            }
            Err(Undo::Never(why)) => Err(cannot("There's nothing that undoes this.", why)),
            Err(_) => Err(cannot(
                "It isn't so any more: somebody changed it since.",
                "Nothing to do.",
            )),
        }
    }
}

const NO_CHANNEL: &str =
    "A channel can't be deleted. Rename it, or limit who is in it (`pooch channel`).";
const NO_REMOVAL: &str = "They come back with a new invite link (`pooch invite`).";
const NO_CERT: &str = "Remove the agent from the community (`pooch remove`).";
const NO_DEVICE: &str = "Which devices are yours is what the code decides, or `pooch device`.";
const NO_CAP: &str = "Set what the agent may do anew.";
const NO_VOID: &str =
    "Ban them again, or give them another role. That doesn't undo what they did before.";

/// The entry that does the opposite of `e`: how it was where `e` was
/// written, as long as it still is as `e` made it.
fn opposite(view: &MembershipView, now: &CommunityState, e: &SignedEntry) -> Result<Body, Undo> {
    let Ok(body) = Body::decode(e.entry().kind, &e.entry().body) else {
        return Err(Undo::Changed);
    };
    let before = || view.state_shared(&e.entry().parents);
    let still = |yes: bool| if yes { Ok(()) } else { Err(Undo::Changed) };
    Ok(match body {
        Body::Ban(b) => {
            still(now.is_banned(&b.target))?;
            Body::Unban(Unban { target: b.target })
        }
        Body::Unban(b) => {
            still(before().is_banned(&b.target) && !now.is_banned(&b.target))?;
            Body::Ban(Ban {
                target: b.target,
                reason: None,
            })
        }
        Body::RoleSet(b) => {
            let target = b.target;
            still(now.role(&target) == Some(b.role))?;
            let role = before().role(&target).ok_or(Undo::Changed)?;
            still(role != b.role)?;
            Body::RoleSet(RoleSet { target, role })
        }
        Body::MemberAdd(b) => {
            still(now.is_member(&b.identity))?;
            Body::MemberRemove(MemberRemove { target: b.identity })
        }
        Body::ChannelSet(b) => {
            let then = before();
            let (Some(is), Some(was)) =
                (now.channels.get(&b.channel), then.channels.get(&b.channel))
            else {
                return Err(Undo::Changed);
            };
            let back = |set: &Option<String>, is: &String, was: &String| {
                (set.as_ref() == Some(is) && is != was).then(|| was.clone())
            };
            let name = back(&b.name, &is.name, &was.name);
            let topic = back(&b.topic, &is.topic, &was.topic);
            still(name.is_some() || topic.is_some())?;
            Body::ChannelSet(ChannelSet {
                channel: b.channel,
                name,
                topic,
            })
        }
        Body::ChannelMembers(b) => {
            let then = before();
            let (Some(is), Some(was)) =
                (now.channels.get(&b.channel), then.channels.get(&b.channel))
            else {
                return Err(Undo::Changed);
            };
            let mut set = b.members;
            if let Some(m) = &mut set {
                m.sort_unstable();
            }
            let sorted = |m: &Option<Vec<IdentityId>>| {
                m.clone().map(|mut m| {
                    m.sort_unstable();
                    m
                })
            };
            still(sorted(&is.members) == set && is.members != was.members)?;
            Body::ChannelMembers(ChannelMembers {
                channel: b.channel,
                members: was.members.clone(),
            })
        }
        Body::ProfileSet(b) => {
            let me = e.author_identity();
            let is = now.profiles.get(&me);
            still(is.is_some_and(|p| p.name == b.name && p.avatar == b.avatar))?;
            let was = before().profiles.get(&me).cloned();
            Body::ProfileSet(ProfileSet {
                name: was.as_ref().map_or(String::new(), |p| p.name.clone()),
                avatar: was.and_then(|p| p.avatar),
            })
        }
        Body::AgentPause(b) => {
            still(now.paused.contains(&b.agent) == b.on)?;
            Body::AgentPause(AgentFlag { on: !b.on, ..b })
        }
        Body::AgentMute(b) => {
            still(now.muted.contains(&b.agent) == b.on)?;
            Body::AgentMute(AgentFlag { on: !b.on, ..b })
        }
        Body::MemberRemove(_) => return Err(Undo::Never(NO_REMOVAL)),
        Body::ChannelCreate(_) => return Err(Undo::Never(NO_CHANNEL)),
        Body::AgentCert(_) => return Err(Undo::Never(NO_CERT)),
        Body::AgentCap(_) => return Err(Undo::Never(NO_CAP)),
        Body::Void(_) => return Err(Undo::Never(NO_VOID)),
        Body::DeviceAdd(_) | Body::DeviceRemove(_) => return Err(Undo::Never(NO_DEVICE)),
        _ => return Err(Undo::Changed),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_survives_paper_and_says_only_where() {
        let s = ServerInfo {
            endpoint: "ab".repeat(32),
            relays: vec!["http://192.0.2.1:3340".into()],
            direct: vec!["192.0.2.1:4433".into(), "[2001:db8::1]:4433".into()],
            statement_key: "11".repeat(32),
        };
        let text = address_text(&s);
        assert!(!text.contains(&s.statement_key));
        let back = read_address(&format!("  {}\n", text.replace(',', ", "))).unwrap();
        assert_eq!(back.endpoint, s.endpoint);
        assert_eq!((back.relays, back.direct), (s.relays, s.direct));
        for bad in ["pooch-at:", "pooch-at:abc", "pooch-at:zz,http://x", "hello"] {
            assert!(read_address(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn an_erased_code_is_gone_from_the_folder() {
        let d = tempfile::tempdir().unwrap();
        let code = new_code().unwrap();
        write_code(d.path(), FILE, &code).unwrap();
        let back = read_code(d.path(), FILE).unwrap().unwrap();
        assert_eq!(back.as_bytes(), code.as_bytes());
        let private = pooch_store::files::check_private(&d.path().join(FILE)).unwrap();
        let exposed = matches!(private, pooch_store::files::PrivacyCheck::Exposed(_));
        assert!(!exposed, "{private:?}");
        erase(d.path(), FILE).unwrap();
        erase(d.path(), FILE).unwrap();
        assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 0);
    }

    #[test]
    fn two_different_groups_are_asked_for() {
        for _ in 0..200 {
            let [a, b] = MemberCore::code_questions().unwrap();
            assert!(a < b && b < GROUPS);
        }
    }
}
