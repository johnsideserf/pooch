//! The control channel: who a peer is, before any sync.
//!
//! Every frame on a Pooch connection starts with one channel byte
//! ([`CH_SYNC`], [`CH_CONTROL`] or [`CH_FILE`]). Sync frames go to the `SyncNode` only
//! after the peer authenticated on the control channel:
//!
//! ```text
//! client                                    host
//!                         ◀──────────────  Challenge { nonce, community, heads }
//! Join { invite_id, proof, identity_genesis, key_package }   (a new member)
//!   or DeviceAuth { identity, device, sig }                  (a known device)
//!                         ──────────────▶
//!                         ◀──────────────  Welcome { genesis, statement key, … }
//!                                          or Refused { code, message }
//! ```
//!
//! - `Join` proves the invite secret with a MAC over the transcript (see
//!   `pooch-invite`); the host then signs `member_add`, which it may for
//!   being on the server list.
//! - `DeviceAuth` signs the transcript with a device key that is valid in
//!   the identity's chain now; agents and new devices use it too.
//! - `Join` carries the joiner's MLS KeyPackage as a signed `key_package`
//!   key-log entry, covered by the invite proof (spike 4).
//! - `Welcome` carries `mls_welcome`: the MLS Welcome for that key
//!   package, or empty when it is too big to inline or the peer signed in
//!   with `DeviceAuth` (then it comes through the key log).
//!
//! An authenticated member may also ask the host for an invite link
//! (`CreateInvite`, mod and up), or to turn off every open one
//! (`RevokeInvites`, mod and up; spike 10).
//!
//! **Coming back** (spike 10). Someone who was removed keeps their profile
//! and uses it again with a new invite: `Rejoin` proves the invite (over
//! their stored `identity_genesis` and no key package) and, like
//! `DeviceAuth`, signs with a device of that identity. `Join` is only for
//! an identity the community has never seen: everything in it is public
//! to members except the invite proof, so taking it for a known identity
//! would let anyone with an open link sign in as somebody else.
//!
//! **Put out** (spike 10). `Refused` with a code from [`Ended`] says this
//! person isn't in the community any more. It comes in answer to a
//! sign-in, or at any time in a running session, which the host then
//! closes.
//!
//! **Both sides of a quarrel** (spike 10). Two people of the same rank who
//! remove or ban each other while disconnected both stay, as ordinary
//! members, until the owner decides (threat-model §6.2). But the first one
//! back would shut the door on the second, whose side nobody would ever
//! hear. So someone just told they are out may answer once with `Appeal`:
//! their own membership entries the host hasn't confirmed. The host tries
//! them on a copy, and keeps them only if by the rules everyone applies the
//! person is then a member again; it answers `Welcome` or `Refused`.
//! Otherwise nothing is stored, so this can't be used to fill the log. Only
//! decisions about people, channels and agents can be appealed with: no
//! device, recovery or name has anything to do with a quarrel.
//!
//! **A removed device** (spike 15) hears `device.removed`, in the same two
//! ways. It can't appeal: a device that was removed is never one again, so
//! nothing it could show would let it back in. The person's other devices
//! aren't touched.
//!
//! **Recovery** (spike 17). Somebody with a recovery code and no device
//! proves the code instead: `Recover` is signed with the key made from it,
//! over the challenge and the new device's key. If that key can still speak
//! for somebody here, the host answers with a report (`crate::report`) of
//! what that person's devices did and what a recovery has to cite, in
//! parts (`RecoverReport`). Each part after the first is asked for
//! (`RecoverNext`), so a slow line gets it all, and one that got lost is
//! asked for again. Their app makes the `identity_recover` entry from it and
//! hands it in (`RecoverEntry`) on the same connection. The host answers
//! `Welcome`, and says the same to the same device with the same code
//! whenever it asks again: the first answer may have got lost. That lets
//! nobody in; the new device then signs in like any other.
//!
//! Until the proof, the host tells nothing but what everybody who connects
//! hears, and stores nothing. After it, it stores one entry, which must name
//! the very device that was proven and must have seen all that this person's
//! devices did. (If that is more than one entry can cite, the host first
//! ties it together with entries of its own that change nothing.) So that
//! this is possible while a thief's device is busy, the host holds back
//! everybody else's entries in this person's name meanwhile, for a minute
//! at most and not over and over (`HostCore::hold`). An earlier device
//! hears `device.recovered`.
//!
//! Somebody who was removed proves an invite as well, like in `Rejoin`, and
//! is added again as an ordinary member.
//!
//! `CodeSaved` is the owner's app saying that the owner saved their code:
//! before that the host makes no invite links. Nobody else's app says
//! anything about codes.
//!
//! **Versions** (spike 17). An app that can't read what a newer one writes
//! doesn't notice, say, that a recovery put devices out, and would go on
//! trusting them. So the host says its `Level` just before the challenge,
//! and an app answers with its own before it signs in. The host turns away
//! whoever doesn't, or says less than [`LEVEL`], with words that ask for an
//! update. An app that hears no level doesn't send a join: that server
//! couldn't read it.
//!
//! **Presence** (spike 7) is ephemeral and never signed or logged: an
//! authenticated client says how it wants to appear (`Presence`: online,
//! idle, or hidden for "appear offline"), and the host sends every
//! authenticated current member the list of who is online or idle now
//! (`PresenceList`). Only people the host let in ever get the list, and a
//! hidden device is left out of it entirely. The host keeps it in memory
//! only: after a restart everyone shows offline until their app connects
//! again and says so.

use std::net::SocketAddr;

use pooch_crypto::{Mac, PublicKey, Signature};
use pooch_invite::JoinTranscript;
use pooch_wire::WireError;
use pooch_wire::codec::{Dec, Enc, decode_canonical};
use pooch_wire::{CommunityId, EntryId, IdentityId};

use crate::places::{MOST_DIRECT, MOST_RELAYS, MOST_URL};

/// Channel byte for sync frames.
pub const CH_SYNC: u8 = 0;
/// Channel byte for control frames.
pub const CH_CONTROL: u8 = 1;
/// Channel byte for file frames (spike 9, [`crate::files`]). Like sync,
/// only after sign-in.
pub const CH_FILE: u8 = 2;

/// What this build understands: 1 is recovery codes (spike 17), 2 the sync
/// messages of version 3, 4 the server's statements of version 4. 5 is the
/// server without a rank: an app from before would judge the same entries by
/// other rules than everybody else, so it is turned away until it is updated.
/// Whenever that happens again, this goes up with
/// [`crate::profile::VERSION`]. An app from before level 1 says no level at
/// all.
pub const LEVEL: u32 = 5;

/// A control message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Control {
    /// Host → client, on connect.
    Challenge {
        /// Fresh random bytes.
        nonce: [u8; 32],
        /// The community.
        community: CommunityId,
        /// Membership heads, for a joiner's `identity_genesis` parents.
        heads: Vec<EntryId>,
    },
    /// Client → host: join with an invite.
    Join {
        /// The invite ID.
        invite_id: [u8; 16],
        /// MAC over the join transcript.
        proof: Mac,
        /// The joiner's encoded `identity_genesis`.
        identity_genesis: Vec<u8>,
        /// The joiner's encoded `key_package` key-log entry (seq 2).
        key_package: Vec<u8>,
    },
    /// Client → host: an existing device.
    DeviceAuth {
        /// The identity.
        identity: IdentityId,
        /// The device key.
        device: PublicKey,
        /// Signature over the auth transcript.
        sig: Signature,
    },
    /// Host → client: you're in.
    Welcome {
        /// The community genesis entry.
        genesis: Vec<u8>,
        /// The key that signs heads statements.
        statement_key: PublicKey,
        /// The identity the host knows this peer as.
        identity: IdentityId,
        /// The TLS-serialized MLS Welcome, or empty (see the module docs).
        mls_welcome: Vec<u8>,
    },
    /// Host → client: no.
    Refused {
        /// A stable code.
        code: String,
        /// What to tell the person.
        message: String,
    },
    /// Client → host: make an invite link.
    CreateInvite {
        /// Lifetime in seconds.
        lifetime_secs: u64,
        /// Uses allowed.
        max_uses: Option<u32>,
    },
    /// Host → client: the link.
    InviteCreated {
        /// The link.
        link: String,
    },
    /// Client → host: how this device wants to appear (spike 7).
    Presence {
        /// How.
        status: PresenceStatus,
    },
    /// Host → client: who is online or idle now (spike 7). Everyone not
    /// listed is offline (or appearing offline).
    PresenceList {
        /// Identities and how they appear, sorted by identity.
        entries: Vec<(IdentityId, PresenceStatus)>,
    },
    /// Client → host: turn off every open invite link (spike 10).
    RevokeInvites,
    /// Host → client: done.
    InvitesRevoked {
        /// How many were open.
        count: u32,
    },
    /// Client → host: come back after a removal (spike 10).
    Rejoin {
        /// The invite ID.
        invite_id: [u8; 16],
        /// MAC over the join transcript (the stored identity genesis, no
        /// key package).
        proof: Mac,
        /// The identity.
        identity: IdentityId,
        /// The device key.
        device: PublicKey,
        /// Signature over the auth transcript, as in `DeviceAuth`.
        sig: Signature,
    },
    /// Client → host, once, after being told it was removed or banned: what
    /// it did itself before it knew (spike 10; see the module docs).
    Appeal {
        /// Its own membership entries the host hasn't confirmed, parents
        /// first, at most [`MAX_APPEAL`].
        entries: Vec<Vec<u8>>,
    },
    /// Client → host: I have a recovery code (spike 17).
    Recover {
        /// The recovery key.
        key: PublicKey,
        /// The device that is to be this person's.
        device: PublicKey,
        /// An invite and the proof of it (`invite_transcript`), for
        /// somebody who was removed.
        invite: Option<([u8; 16], Mac)>,
        /// The recovery key's signature over [`recover_transcript`].
        sig: Signature,
    },
    /// Host → client: a part of the report for somebody who proved a
    /// recovery code. The first comes unasked.
    RecoverReport {
        /// Counts from 0.
        part: u32,
        /// No more after this one.
        last: bool,
        /// The bytes, at most [`REPORT_PART`].
        bytes: Vec<u8>,
    },
    /// Client → host: send this part of the report.
    RecoverNext {
        /// Which.
        part: u32,
    },
    /// Client → host: the `identity_recover` entry, at most
    /// [`MAX_RECOVER_ENTRY`].
    RecoverEntry {
        /// The entry.
        entry: Vec<u8>,
    },
    /// Client → host: the owner has saved the code with this key.
    CodeSaved {
        /// The recovery key.
        key: PublicKey,
    },
    /// Client → host: this device removes one of its person's devices
    /// (spike 17). There is no answer: if the entry is taken, it comes back
    /// like any other, and otherwise the app signs a new one a second later
    /// ([`crate::devices`]).
    RemoveDevice {
        /// The `device_remove` entry.
        entry: Vec<u8>,
    },
    /// Client → host: this device's person replaces their recovery code
    /// (spike 17). No answer, as for [`Control::RemoveDevice`]; the app
    /// sends the same entry again until its own log says what became of it.
    ReplaceCode {
        /// The `identity_recover` entry, which names no devices.
        entry: Vec<u8>,
    },
    /// Both ways, before anything else: what this side understands
    /// ([`LEVEL`]).
    Level {
        /// The level.
        level: u32,
    },
    /// Host → client: whether this person may start another thread or DM
    /// ([`pooch_log::LogLimits`]). Said after signing in if there is no
    /// room, and whenever it changes. The app can't work it out by itself:
    /// it doesn't know who came in by the same link.
    Room {
        /// Whether there is any.
        left: bool,
    },
    /// Host → client: where the host can be reached
    /// ([`crate::places`]). Said after signing in, and again whenever it
    /// changes. Only members hear it, over a connection that has proven the
    /// host's key. An app that doesn't know this message passes over it.
    Addresses {
        /// Relay URLs, best first; at most [`MOST_RELAYS`].
        relays: Vec<String>,
        /// Direct UDP addresses; at most [`MOST_DIRECT`].
        direct: Vec<SocketAddr>,
    },
}

/// Bytes of the report in one [`Control::RecoverReport`].
pub const REPORT_PART: usize = 24 * 1024;
/// The largest entry in a [`Control::RecoverEntry`],
/// [`Control::RemoveDevice`] or [`Control::ReplaceCode`]: it cites several
/// hundred others at most.
pub const MAX_RECOVER_ENTRY: usize = 26 * 1024;

/// Entries in one [`Control::Appeal`].
pub const MAX_APPEAL: usize = 32;

/// The number of [`Control::RemoveDevice`].
const REMOVE_DEVICE: u64 = 19;

/// Whether `bytes`, which don't decode, were meant as a
/// [`Control::RemoveDevice`]. That is no reason to end a session: the app
/// would only come back with the next try.
pub(crate) fn is_removal(bytes: &[u8]) -> bool {
    // An array of two, and the number.
    bytes.starts_with(&[0x82, REMOVE_DEVICE as u8])
}

/// Why this person's time in a community ended (spike 10).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ended {
    /// Removed: a new invite lets them back in.
    Removed,
    /// Banned.
    Banned,
    /// An agent whose owner isn't in the community any more.
    AgentStopped,
    /// This device isn't one of the person's any more (spike 15). They may
    /// still be a member, with others.
    DeviceRemoved,
    /// This device isn't one of the person's any more because their
    /// recovery code was used (spike 17).
    Recovered,
}

impl Ended {
    /// The refusal code on the wire and in `profile.json`.
    pub fn code(self) -> &'static str {
        match self {
            Ended::Removed => "member.removed",
            Ended::Banned => "member.banned",
            Ended::AgentStopped => "member.agent_stopped",
            Ended::DeviceRemoved => "device.removed",
            Ended::Recovered => "device.recovered",
        }
    }

    /// Reads a refusal code; `None` for a refusal of something else.
    pub fn from_code(code: &str) -> Option<Ended> {
        [
            Ended::Removed,
            Ended::Banned,
            Ended::AgentStopped,
            Ended::DeviceRemoved,
            Ended::Recovered,
        ]
        .into_iter()
        .find(|e| e.code() == code)
    }

    /// Whether someone told this may answer with an `Appeal` (spike 10). A
    /// removed device may not: no entry can make it a device again, so there
    /// is nothing to hear. An agent has nobody to quarrel with.
    pub fn may_appeal(self) -> bool {
        matches!(self, Ended::Removed | Ended::Banned)
    }

    /// What to tell the person.
    pub fn words(self) -> &'static str {
        match self {
            Ended::Recovered => {
                "Your recovery code was used in this community, so this device isn't on your account there any more. If that was you, link this device again from the one you recovered on. If it wasn't, somebody else has your code: tell the people in the community another way."
            }
            Ended::Removed => {
                "You've been removed from this community. You can come back if someone there sends you a new invite link."
            }
            Ended::Banned => "You've been banned from this community.",
            Ended::AgentStopped => {
                "This agent has stopped: the person who runs it isn't in the community any more."
            }
            Ended::DeviceRemoved => {
                "This device was removed from your account in this community. It gets nothing new, and it can't be added again."
            }
        }
    }
}

/// How someone appears (spike 7).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PresenceStatus {
    /// Using the app now.
    Online,
    /// The app is open but they haven't touched it for a while.
    Idle,
    /// "Appear offline": connected, but shown as offline to everyone.
    Hidden,
}

impl PresenceStatus {
    fn code(self) -> u64 {
        match self {
            PresenceStatus::Online => 0,
            PresenceStatus::Idle => 1,
            PresenceStatus::Hidden => 2,
        }
    }

    fn from_code(c: u64) -> Result<PresenceStatus, WireError> {
        Ok(match c {
            0 => PresenceStatus::Online,
            1 => PresenceStatus::Idle,
            2 => PresenceStatus::Hidden,
            _ => return Err(WireError::Shape(format!("unknown presence {c}"))),
        })
    }
}

/// The bytes a device signs to authenticate.
pub fn device_auth_transcript(
    community: &CommunityId,
    host_peer: &[u8; 32],
    client_peer: &[u8; 32],
    nonce: &[u8; 32],
    identity: &IdentityId,
) -> Vec<u8> {
    let mut e = Enc::new();
    e.array(6)
        .str("pooch device auth v1")
        .hash(community)
        .bytes(host_peer)
        .bytes(client_peer)
        .bytes(nonce)
        .hash(identity);
    e.into_bytes()
}

/// The bytes a recovery key signs to prove a code (spike 17). They name the
/// device that is to come back, so nobody in between can put in their own.
pub fn recover_transcript(
    community: &CommunityId,
    host_peer: &[u8; 32],
    client_peer: &[u8; 32],
    nonce: &[u8; 32],
    device: &PublicKey,
) -> Vec<u8> {
    let mut e = Enc::new();
    e.array(6)
        .str("pooch recover v1")
        .hash(community)
        .bytes(host_peer)
        .bytes(client_peer)
        .bytes(nonce)
        .key(device);
    e.into_bytes()
}

/// What the invite proof in a [`Control::Recover`] covers: `recover`, the
/// bytes the recovery key signs, where a join has the first entry.
pub(crate) fn invite_transcript(
    community: CommunityId,
    host_peer: [u8; 32],
    client_peer: [u8; 32],
    nonce: [u8; 32],
    recover: &[u8],
) -> JoinTranscript<'_> {
    JoinTranscript {
        community,
        host_peer,
        joiner_peer: client_peer,
        challenge: nonce,
        identity_genesis: recover,
        key_package: &[],
    }
}

fn fixed<const N: usize>(d: &mut Dec<'_>, what: &str) -> Result<[u8; N], WireError> {
    <[u8; N]>::try_from(d.bytes()?).map_err(|_| WireError::Shape(format!("{what}: wrong length")))
}

fn flag(d: &mut Dec<'_>) -> Result<bool, WireError> {
    match d.u64()? {
        0 => Ok(false),
        1 => Ok(true),
        n => Err(WireError::Shape(format!("{n} is neither yes nor no"))),
    }
}

fn short(d: &mut Dec<'_>, max: usize) -> Result<Vec<u8>, WireError> {
    let b = d.bytes()?;
    if b.len() > max {
        return Err(WireError::Shape(format!("{} bytes, not {max}", b.len())));
    }
    Ok(b.to_vec())
}

impl Control {
    /// What kind of message it is, for a log line: nothing of what is in it.
    pub fn name(&self) -> String {
        let all = format!("{self:?}");
        all.chars()
            .take_while(char::is_ascii_alphanumeric)
            .collect()
    }

    /// Canonical bytes (without the channel byte).
    pub fn encode(&self) -> Vec<u8> {
        let mut e = Enc::new();
        match self {
            Control::Challenge {
                nonce,
                community,
                heads,
            } => {
                e.array(4).u64(0).bytes(nonce).hash(community);
                e.list(heads, |e, h| {
                    e.hash(h);
                });
            }
            Control::Join {
                invite_id,
                proof,
                identity_genesis,
                key_package,
            } => {
                e.array(5)
                    .u64(1)
                    .bytes(invite_id)
                    .bytes(&proof.0)
                    .bytes(identity_genesis)
                    .bytes(key_package);
            }
            Control::DeviceAuth {
                identity,
                device,
                sig,
            } => {
                e.array(4).u64(2).hash(identity).key(device).bytes(&sig.0);
            }
            Control::Welcome {
                genesis,
                statement_key,
                identity,
                mls_welcome,
            } => {
                e.array(5)
                    .u64(3)
                    .bytes(genesis)
                    .key(statement_key)
                    .hash(identity)
                    .bytes(mls_welcome);
            }
            Control::Refused { code, message } => {
                e.array(3).u64(4).str(code).str(message);
            }
            Control::CreateInvite {
                lifetime_secs,
                max_uses,
            } => {
                e.array(3).u64(5).u64(*lifetime_secs);
                e.opt(max_uses, |e, m| {
                    e.u64(u64::from(*m));
                });
            }
            Control::InviteCreated { link } => {
                e.array(2).u64(6).str(link);
            }
            Control::Presence { status } => {
                e.array(2).u64(7).u64(status.code());
            }
            Control::PresenceList { entries } => {
                e.array(2).u64(8);
                e.list(entries, |e, (id, s)| {
                    e.array(2).hash(id).u64(s.code());
                });
            }
            Control::RevokeInvites => {
                e.array(1).u64(9);
            }
            Control::InvitesRevoked { count } => {
                e.array(2).u64(10).u64(u64::from(*count));
            }
            Control::Rejoin {
                invite_id,
                proof,
                identity,
                device,
                sig,
            } => {
                e.array(6)
                    .u64(11)
                    .bytes(invite_id)
                    .bytes(&proof.0)
                    .hash(identity)
                    .key(device)
                    .bytes(&sig.0);
            }
            Control::Appeal { entries } => {
                e.array(2).u64(12);
                e.list(entries, |e, b| {
                    e.bytes(b);
                });
            }
            Control::Recover {
                key,
                device,
                invite,
                sig,
            } => {
                e.array(5).u64(13).key(key).key(device);
                e.opt(invite, |e, (id, proof)| {
                    e.array(2).bytes(id).bytes(&proof.0);
                });
                e.bytes(&sig.0);
            }
            Control::RecoverReport { part, last, bytes } => {
                e.array(4)
                    .u64(14)
                    .u64(u64::from(*part))
                    .u64(u64::from(*last))
                    .bytes(bytes);
            }
            Control::RecoverNext { part } => {
                e.array(2).u64(18).u64(u64::from(*part));
            }
            Control::RecoverEntry { entry } => {
                e.array(2).u64(15).bytes(entry);
            }
            Control::CodeSaved { key } => {
                e.array(2).u64(16).key(key);
            }
            Control::RemoveDevice { entry } => {
                e.array(2).u64(REMOVE_DEVICE).bytes(entry);
            }
            Control::ReplaceCode { entry } => {
                e.array(2).u64(20).bytes(entry);
            }
            Control::Level { level } => {
                e.array(2).u64(17).u64(u64::from(*level));
            }
            Control::Room { left } => {
                e.array(2).u64(21).bool(*left);
            }
            Control::Addresses { relays, direct } => {
                e.array(3).u64(22);
                e.list(relays, |e, r| {
                    e.str(r);
                });
                let direct: Vec<String> = direct.iter().map(SocketAddr::to_string).collect();
                e.list(&direct, |e, a| {
                    e.str(a);
                });
            }
        }
        e.into_bytes()
    }

    /// Decodes, strictly.
    pub fn decode(bytes: &[u8]) -> Result<Control, WireError> {
        decode_canonical(
            bytes,
            |d| {
                let n = d.array_any()?;
                let tag = d.u64()?;
                let want = match tag {
                    0 | 2 | 14 => 4,
                    1 | 3 | 13 => 5,
                    4 | 5 | 22 => 3,
                    6..=8 | 10 | 12 | 15..=21 => 2,
                    9 => 1,
                    11 => 6,
                    _ => return Err(WireError::Shape(format!("unknown control message {tag}"))),
                };
                if n != want {
                    return Err(WireError::Shape("control message length".into()));
                }
                Ok(match tag {
                    0 => Control::Challenge {
                        nonce: fixed(d, "nonce")?,
                        community: d.hash()?,
                        heads: d.list(|d| d.hash())?,
                    },
                    1 => Control::Join {
                        invite_id: fixed(d, "invite id")?,
                        proof: Mac(fixed(d, "proof")?),
                        identity_genesis: d.bytes()?.to_vec(),
                        key_package: d.bytes()?.to_vec(),
                    },
                    2 => Control::DeviceAuth {
                        identity: d.hash()?,
                        device: d.key()?,
                        sig: Signature(fixed(d, "signature")?),
                    },
                    3 => Control::Welcome {
                        genesis: d.bytes()?.to_vec(),
                        statement_key: d.key()?,
                        identity: d.hash()?,
                        mls_welcome: d.bytes()?.to_vec(),
                    },
                    4 => Control::Refused {
                        code: d.str()?,
                        message: d.str()?,
                    },
                    5 => Control::CreateInvite {
                        lifetime_secs: d.u64()?,
                        max_uses: d.opt(|d| d.u32())?,
                    },
                    6 => Control::InviteCreated { link: d.str()? },
                    7 => Control::Presence {
                        status: PresenceStatus::from_code(d.u64()?)?,
                    },
                    9 => Control::RevokeInvites,
                    10 => Control::InvitesRevoked { count: d.u32()? },
                    11 => Control::Rejoin {
                        invite_id: fixed(d, "invite id")?,
                        proof: Mac(fixed(d, "proof")?),
                        identity: d.hash()?,
                        device: d.key()?,
                        sig: Signature(fixed(d, "signature")?),
                    },
                    12 => {
                        let entries = d.list(|d| Ok(d.bytes()?.to_vec()))?;
                        if entries.len() > MAX_APPEAL {
                            return Err(WireError::Shape("appeal too long".into()));
                        }
                        Control::Appeal { entries }
                    }
                    13 => Control::Recover {
                        key: d.key()?,
                        device: d.key()?,
                        invite: d.opt(|d| {
                            d.array_of(2)?;
                            Ok((fixed(d, "invite id")?, Mac(fixed(d, "proof")?)))
                        })?,
                        sig: Signature(fixed(d, "signature")?),
                    },
                    14 => Control::RecoverReport {
                        part: d.u32()?,
                        last: flag(d)?,
                        bytes: short(d, REPORT_PART)?,
                    },
                    18 => Control::RecoverNext { part: d.u32()? },
                    15 => Control::RecoverEntry {
                        entry: short(d, MAX_RECOVER_ENTRY)?,
                    },
                    16 => Control::CodeSaved { key: d.key()? },
                    17 => Control::Level { level: d.u32()? },
                    21 => Control::Room { left: d.bool()? },
                    22 => {
                        let relays = d.list(|d| d.str())?;
                        let direct = d.list(|d| {
                            let a = d.str()?;
                            a.parse::<SocketAddr>()
                                .map_err(|_| WireError::Shape("an address".into()))
                        })?;
                        if relays.len() > MOST_RELAYS
                            || direct.len() > MOST_DIRECT
                            || relays.iter().any(|r| r.len() > MOST_URL)
                        {
                            return Err(WireError::Shape("too many addresses".into()));
                        }
                        Control::Addresses { relays, direct }
                    }
                    REMOVE_DEVICE => Control::RemoveDevice {
                        entry: short(d, MAX_RECOVER_ENTRY)?,
                    },
                    20 => Control::ReplaceCode {
                        entry: short(d, MAX_RECOVER_ENTRY)?,
                    },
                    _ => {
                        let entries = d.list(|d| {
                            d.array_of(2)?;
                            Ok((d.hash()?, PresenceStatus::from_code(d.u64()?)?))
                        })?;
                        if !entries.windows(2).all(|w| w[0].0 < w[1].0) {
                            return Err(WireError::UnsortedSet);
                        }
                        Control::PresenceList { entries }
                    }
                })
            },
            Control::encode,
        )
    }

    /// The frame bytes: channel byte, then the message.
    pub fn to_frame(&self) -> Vec<u8> {
        let mut out = vec![CH_CONTROL];
        out.extend_from_slice(&self.encode());
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pooch_wire::Hash;

    #[test]
    fn every_message_round_trips() {
        let msgs = vec![
            Control::Challenge {
                nonce: [1; 32],
                community: Hash([2; 32]),
                heads: vec![Hash([3; 32])],
            },
            Control::Join {
                invite_id: [4; 16],
                proof: Mac([5; 32]),
                identity_genesis: vec![6],
                key_package: Vec::new(),
            },
            Control::DeviceAuth {
                identity: Hash([7; 32]),
                device: PublicKey([8; 32]),
                sig: Signature([9; 64]),
            },
            Control::Welcome {
                genesis: vec![10],
                statement_key: PublicKey([11; 32]),
                identity: Hash([12; 32]),
                mls_welcome: Vec::new(),
            },
            Control::Refused {
                code: "invite.expired".into(),
                message: "This invite link expired.".into(),
            },
            Control::CreateInvite {
                lifetime_secs: 60,
                max_uses: Some(1),
            },
            Control::InviteCreated {
                link: "https://pooch.chat/i#x".into(),
            },
            Control::Presence {
                status: PresenceStatus::Hidden,
            },
            Control::PresenceList {
                entries: vec![
                    (Hash([1; 32]), PresenceStatus::Online),
                    (Hash([2; 32]), PresenceStatus::Idle),
                ],
            },
            Control::PresenceList {
                entries: Vec::new(),
            },
            Control::RevokeInvites,
            Control::InvitesRevoked { count: 3 },
            Control::Rejoin {
                invite_id: [4; 16],
                proof: Mac([5; 32]),
                identity: Hash([7; 32]),
                device: PublicKey([8; 32]),
                sig: Signature([9; 64]),
            },
            Control::Appeal {
                entries: vec![vec![1, 2], vec![3]],
            },
        ];
        for m in msgs {
            assert_eq!(Control::decode(&m.encode()).unwrap(), m);
            assert_eq!(m.to_frame()[0], CH_CONTROL);
        }
        // An unknown message, and a known one of the wrong length.
        assert!(Control::decode(&[0x82, 0x13, 0x00]).is_err());
        assert!(Control::decode(&[0x82, 0x09, 0x00]).is_err());
        // Where the host is: no more than an invite link holds.
        let at = |relays: usize, direct: usize| Control::Addresses {
            relays: vec!["http://81.2.3.4:20001".into(); relays],
            direct: vec!["81.2.3.4:20002".parse().unwrap(); direct],
        };
        let most = at(MOST_RELAYS, MOST_DIRECT);
        assert_eq!(Control::decode(&most.encode()).unwrap(), most);
        assert!(Control::decode(&at(MOST_RELAYS + 1, 1).encode()).is_err());
        assert!(Control::decode(&at(1, MOST_DIRECT + 1).encode()).is_err());
        let entries = vec![vec![1]; MAX_APPEAL + 1];
        assert!(Control::decode(&Control::Appeal { entries }.encode()).is_err());
    }

    /// Spike 10's messages, byte for byte, so that an app and a server of
    /// different versions keep understanding each other.
    #[test]
    fn spike_10_messages_are_golden() {
        let b = |n: u8, len: usize| format!("{n:02x}").repeat(len);
        let cases = [
            (Control::RevokeInvites, "8109".to_string()),
            (Control::InvitesRevoked { count: 3 }, "820a03".into()),
            (
                Control::Rejoin {
                    invite_id: [4; 16],
                    proof: Mac([5; 32]),
                    identity: Hash([7; 32]),
                    device: PublicKey([8; 32]),
                    sig: Signature([9; 64]),
                },
                format!(
                    "860b50{}5820{}5820{}5820{}5840{}",
                    b(4, 16),
                    b(5, 32),
                    b(7, 32),
                    b(8, 32),
                    b(9, 64)
                ),
            ),
            (
                Control::Appeal {
                    entries: vec![vec![1, 2], vec![3]],
                },
                "820c824201024103".into(),
            ),
        ];
        for (m, hex) in cases {
            let got: String = m.encode().iter().map(|x| format!("{x:02x}")).collect();
            assert_eq!(got, hex, "{m:?}");
        }
        let codes = [Ended::Removed, Ended::Banned, Ended::AgentStopped].map(Ended::code);
        let want = ["member.removed", "member.banned", "member.agent_stopped"];
        assert_eq!(codes, want);
        // Spike 15.
        assert_eq!(Ended::DeviceRemoved.code(), "device.removed");
        assert_eq!(
            Ended::from_code("device.removed"),
            Some(Ended::DeviceRemoved)
        );
    }

    /// Spike 17's messages, byte for byte, and their limits.
    #[test]
    fn spike_17_messages_are_golden() {
        let b = |n: u8, len: usize| format!("{n:02x}").repeat(len);
        let recover = |invite| Control::Recover {
            key: PublicKey([1; 32]),
            device: PublicKey([2; 32]),
            invite,
            sig: Signature([3; 64]),
        };
        let report = |len: usize| Control::RecoverReport {
            part: 7,
            last: true,
            bytes: vec![6; len],
        };
        let cases = [
            (
                recover(None),
                format!("850d5820{}5820{}f65840{}", b(1, 32), b(2, 32), b(3, 64)),
            ),
            (
                recover(Some(([5; 16], Mac([6; 32])))),
                format!(
                    "850d5820{}5820{}8250{}5820{}5840{}",
                    b(1, 32),
                    b(2, 32),
                    b(5, 16),
                    b(6, 32),
                    b(3, 64)
                ),
            ),
            (report(2), "840e0701420606".into()),
            (Control::RecoverNext { part: 3 }, "821203".into()),
            (Control::RecoverEntry { entry: vec![8] }, "820f4108".into()),
            (
                Control::CodeSaved {
                    key: PublicKey([9; 32]),
                },
                format!("82105820{}", b(9, 32)),
            ),
            (Control::Level { level: 1 }, "821101".into()),
            (Control::Room { left: false }, "8215f4".into()),
            (Control::RemoveDevice { entry: vec![8] }, "82134108".into()),
            (Control::ReplaceCode { entry: vec![8] }, "82144108".into()),
        ];
        for (m, hex) in cases {
            assert_eq!(pooch_crypto::to_hex(&m.encode()), hex, "{m:?}");
            assert_eq!(Control::decode(&m.encode()).unwrap(), m);
        }
        let fits = |m: Control| Control::decode(&m.encode()).is_ok();
        for len in [MAX_RECOVER_ENTRY, MAX_RECOVER_ENTRY + 1] {
            let entry = vec![0; len];
            let ok = len == MAX_RECOVER_ENTRY;
            let removal = Control::RemoveDevice {
                entry: entry.clone(),
            };
            assert!(is_removal(&removal.encode()));
            assert_eq!(fits(removal), ok);
            assert_eq!(fits(Control::ReplaceCode { entry }), ok);
        }
        let entry = |len| Control::RecoverEntry {
            entry: vec![0; len],
        };
        assert!(fits(entry(MAX_RECOVER_ENTRY)) && !fits(entry(MAX_RECOVER_ENTRY + 1)));
        assert!(entry(MAX_RECOVER_ENTRY).to_frame().len() < pooch_transport::MAX_FRAME);
        assert!(fits(report(REPORT_PART)) && !fits(report(REPORT_PART + 1)));
        assert!(report(REPORT_PART).to_frame().len() < pooch_transport::MAX_FRAME);
        assert_eq!(Ended::Recovered.code(), "device.recovered");
        assert_eq!(Ended::from_code("device.recovered"), Some(Ended::Recovered));
    }
}
