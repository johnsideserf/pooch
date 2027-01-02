//! A profile on disk: one host, member or agent in one community.
//!
//! ```text
//! <profile>/
//!   profile.json     settings and where the server is (no secrets)
//!   device.key       Ed25519 seed of this device          (owner-only)
//!   transport.key    Iroh endpoint secret key             (owner-only)
//!   invites.cbor     host only: issued invites             (owner-only)
//!   mls.kv           MLS group state, period keys          (owner-only)
//!   outbox.kv        members: messages not yet sent        (owner-only)
//!   entries.log      every entry this profile stored
//!   statements.kv    heads statements kept for anchoring (spike 8)
//!   checked.json     members: whom you compared numbers with (owner-only)
//!   devices-told.json  members: what you were told about your devices
//!                                                           (owner-only)
//!   files/           encrypted files (spike 9, `pooch-files`)
//!   lock             held while a Pooch process uses it
//! ```
//!
//! Spike 8: the server signs heads statements with its device key (it is
//! an identity in the server list), so there is no separate
//! `statement.key` any more; `ServerInfo::statement_key` is the server's
//! device key.
//!
//! Keys are raw 32-byte seeds, created from OS randomness. There is no
//! OS keystore and no encryption at rest yet (POC-grade; see
//! `pooch-store`).

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use pooch_crypto::SigningKey;
use pooch_log::{CommunityStore, StatementChange};
use pooch_store::files::{Privacy, read_optional, write_atomic};
use pooch_store::{EntryLog, FileLog, KvOp, KvStore, ProfileLock, Repair};
use pooch_wire::statement::StatementDelta;
use pooch_wire::{CommunityId, Hash, IdentityId};
use serde::{Deserialize, Serialize};

use crate::error::CoreError;

/// What kind of profile.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProfileKind {
    /// The community server.
    Host,
    /// A person's device.
    Member,
    /// An agent run by a person.
    Agent,
}

/// How a member reaches the server.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerInfo {
    /// The server's Iroh endpoint ID (hex).
    pub endpoint: String,
    /// Relay URLs, best first.
    pub relays: Vec<String>,
    /// Direct UDP addresses.
    pub direct: Vec<String>,
    /// The key that signs the server's heads statements (hex): since spike
    /// 8, the server's device key.
    pub statement_key: String,
}

/// Community settings chosen at creation (the setup questions).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Settings {
    /// "everything" (new members see all history) or "from_join".
    pub history: String,
    /// Days to keep messages; `None` = forever. Nothing deletes them yet,
    /// so neither the command line nor the app asks for it.
    pub retention_days: Option<u32>,
    /// "direct" or "private".
    pub mode: String,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            history: "everything".into(),
            retention_days: None,
            mode: "direct".into(),
        }
    }
}

/// Statement numbers reserved per write of `profile.json`.
const STMT_BLOCK: u64 = 1000;
/// About as much of the statements is written at once.
const ONE_WRITE: usize = 4 << 20;

/// Which numbers this device has used for its heads statements. Kept apart
/// from the statements, because whoever uses a number twice looks like a
/// liar to everybody.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stated {
    /// No statement has a higher number than this.
    pub upto: u64,
    /// The last statements were gone or couldn't be read at a start, or
    /// weren't kept because this device had no say then; and none was signed
    /// and kept since. So it goes on above `upto`.
    pub lost: bool,
}

/// Host-only settings.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostConfig {
    /// TCP port of the community relay (kept across restarts so links
    /// keep working).
    pub relay_port: u16,
    /// UDP port of the server's Iroh endpoint.
    pub quic_port: u16,
    /// IP to bind; "0.0.0.0" normally, "127.0.0.1" for local tests.
    pub bind_ip: String,
    /// The setup answers.
    pub settings: Settings,
    /// A member-run backup relay, if configured (ladder step 2).
    pub backup_relay: Option<String>,
    /// Try UPnP / NAT-PMP / PCP on the local router (ladder step 1).
    pub port_mapping: bool,
    /// The public IPv4 address the host entered, after opening both ports in
    /// the router by hand.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub public_address: Option<std::net::Ipv4Addr>,
    /// The public ports that the router opened last, for the relay (TCP) and
    /// the server (UDP). People outside know these, so it is asked for the
    /// same again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub public_ports: Option<(u16, u16)>,
    /// Limits on files (spike 9).
    #[serde(default)]
    pub files: crate::files::FileLimits,
    /// The recovery key (hex) of the code the owner said they saved (spike
    /// 17). While it isn't the owner's current one, there are no invite
    /// links.
    #[serde(default)]
    pub owner_code_saved: Option<String>,
    /// Where the invite links of the last run pointed, for the address the
    /// owner writes down (spike 17).
    #[serde(default)]
    pub reachable_at: Option<ServerInfo>,
    /// The server noticed that this folder was put back to an earlier
    /// state, and lacks entries that it had (spike 17). For `pooch doctor`.
    #[serde(default)]
    pub put_back: bool,
}

/// Agent-only settings.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentConfig {
    /// The agent's name.
    pub name: String,
    /// The owner's identity (hex).
    pub owner: String,
}

/// `profile.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileConfig {
    /// The version of the folder ([`VERSION`]).
    pub version: u32,
    /// Host, member or agent.
    pub kind: ProfileKind,
    /// Community ID (hex).
    pub community: String,
    /// Community name.
    pub community_name: String,
    /// This profile's identity (hex). For a host: the server's identity,
    /// which signs `member_add` for invite joins.
    pub identity: String,
    /// How to reach the server (members and agents; the host's own copy
    /// of what goes into invites).
    pub server: ServerInfo,
    /// The next `seq` this device signs with (durable device state).
    pub next_seq: u64,
    /// The numbers of its heads statements, if it signs any (the server, the
    /// owner's and admins' devices).
    #[serde(default)]
    pub stated: Stated,
    /// A name for this device.
    pub device_name: String,
    /// Host settings.
    #[serde(default)]
    pub host: Option<HostConfig>,
    /// Agent settings.
    #[serde(default)]
    pub agent: Option<AgentConfig>,
    /// Host only: the founding welcome message for `#general`, posted
    /// (sealed) by the server once the channel's MLS group exists, then
    /// cleared. Content can't be written before there are keys to seal it
    /// with.
    #[serde(default)]
    pub pending_welcome: Option<String>,
    /// Members: how long the last successful connection to the server
    /// took to come up (ms). A command gives a first connection attempt
    /// a little more than this before working from saved data (spike 5).
    #[serde(default)]
    pub last_connect_ms: Option<u64>,
    /// Members: "appear offline" (spike 7). Kept on this device only; the
    /// server is told on each connection.
    #[serde(default)]
    pub appear_offline: bool,
    /// Members: the display name given at join, signed as a `profile_set`
    /// once this identity's membership has synced (spike 7).
    #[serde(default)]
    pub pending_name: Option<String>,
    /// Members: the largest file the server takes, as it last said
    /// (spike 9), so a file that is too big is refused offline too.
    #[serde(default)]
    pub max_file: Option<u64>,
    /// Members (spike 10): the server said this person was removed or
    /// banned (or this agent stopped): the refusal code
    /// ([`crate::control::Ended`]). The app says so and doesn't reconnect;
    /// what is on this device stays.
    #[serde(default)]
    pub ended: Option<String>,
    /// Members (spike 10): ask the server to turn off open invite links as
    /// soon as it can be reached (chosen when removing or banning someone).
    #[serde(default)]
    pub turn_off_links: bool,
    /// Members (spike 11): the most the files kept on this device may
    /// take, in bytes; `None` for [`crate::files::kept::DEFAULT_LIMIT`].
    #[serde(default)]
    pub keep_files: Option<u64>,
    /// Members (spike 15): what the devices added from this one call
    /// themselves, by device key (hex). Never sent.
    #[serde(default)]
    pub device_names: BTreeMap<String, String>,
    /// Members (spike 17): devices of yours, by key (hex), that you removed
    /// and that the server hasn't let go of yet. This device signs the
    /// removal again until it has ([`crate::devices`]).
    #[serde(default)]
    pub removing: Vec<String>,
    /// Members (spike 17): what you said here about your recovery code.
    /// The code itself is never in this file.
    #[serde(default)]
    pub recovery: Option<crate::recovery::CodeNote>,
    /// Members: the addresses in `server` are the server's own word, not
    /// only a link's ([`crate::places`]).
    #[serde(default)]
    pub server_said: bool,
    /// Members: where the server said it was before, newest first.
    #[serde(default)]
    pub earlier: Vec<crate::places::Place>,
    /// Members: addresses from a link that was pasted here, until the server
    /// answers.
    #[serde(default)]
    pub on_trial: Option<crate::places::Place>,
    /// Members: the place on trial was called at least once. After a start
    /// the known places come first then.
    #[serde(default)]
    pub trial_called: bool,
}

/// Parses 64 hex characters.
pub fn parse_hex32(s: &str) -> Option<[u8; 32]> {
    let b = s.as_bytes();
    if b.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, chunk) in b.chunks(2).enumerate() {
        let hi = (chunk[0] as char).to_digit(16)?;
        let lo = (chunk[1] as char).to_digit(16)?;
        out[i] = u8::try_from(hi * 16 + lo).ok()?;
    }
    Some(out)
}

/// Parses a hash in hex.
pub fn parse_hash(s: &str) -> Option<Hash> {
    parse_hex32(s).map(Hash)
}

impl ProfileConfig {
    /// The community ID.
    pub fn community_id(&self) -> Result<CommunityId, CoreError> {
        parse_hash(&self.community).ok_or_else(|| CoreError::corrupt("profile.json", "community"))
    }

    /// This profile's identity.
    pub fn identity_id(&self) -> Result<IdentityId, CoreError> {
        parse_hash(&self.identity).ok_or_else(|| CoreError::corrupt("profile.json", "identity"))
    }
}

/// The version of a profile folder. One from another version is refused
/// before anything in it is read or written: what its log and keys mean may
/// have changed. In those before 4 the server's statements have another
/// format. A server that can't read its own takes them for lost and never
/// signs again, so nobody could write. In those before 5 the community's
/// server was an admin, so its server list wouldn't count any more, and the
/// groups' keys were stored in another way. An app from back then would also
/// judge what is in the log by other rules, so [`crate::control::LEVEL`] is
/// raised with this, and servers turn it away.
pub const VERSION: u32 = 5;

/// Reads the settings in the profile folder `dir`, without locking it.
pub fn read_config(dir: &Path) -> Result<ProfileConfig, CoreError> {
    #[derive(Deserialize)]
    struct Version {
        version: u32,
    }
    let path = dir.join("profile.json");
    let b = read_optional(&path)?.ok_or_else(|| CoreError::NoProfile(dir.to_path_buf()))?;
    let bad = |e: serde_json::Error| CoreError::corrupt(&path, &e.to_string());
    let Version { version } = serde_json::from_slice(&b).map_err(bad)?;
    match version.cmp(&VERSION) {
        Ordering::Less => Err(CoreError::OldFormat(dir.to_path_buf())),
        Ordering::Greater => Err(CoreError::Cannot(
            format!(
                "The profile in {} was made by a newer version of Pooch than this one. Nothing in it was changed.",
                dir.display()
            ),
            "Update Pooch on this computer, then open it again.",
        )),
        Ordering::Equal => serde_json::from_slice(&b).map_err(bad),
    }
}

/// An open profile, locked for this process.
#[derive(Debug)]
pub struct Profile {
    dir: PathBuf,
    /// Settings.
    pub config: ProfileConfig,
    /// The device key.
    pub device: SigningKey,
    /// The Iroh endpoint secret.
    pub transport_secret: [u8; 32],
    log: FileLog,
    /// Spike 8: heads statements kept durably, by statement ID.
    statements: KvStore,
    /// Everything in that file could be read when it was opened.
    statements_whole: bool,
    /// Changes to them that couldn't be written yet: the last one of each.
    unwritten: BTreeMap<Hash, StatementChange>,
    /// The next write of entries fails.
    #[cfg(test)]
    pub(crate) disk_is_full: bool,
    lock: Option<ProfileLock>,
    /// Set if a torn tail was cut off when opening the log.
    pub repair: Option<Repair>,
}

fn read_key(dir: &Path, name: &str) -> Result<[u8; 32], CoreError> {
    let p = dir.join(name);
    let bytes = read_optional(&p)?.ok_or_else(|| CoreError::MissingKey(p.clone()))?;
    <[u8; 32]>::try_from(bytes.as_slice()).map_err(|_| CoreError::corrupt(&p, "key length"))
}

fn write_key(dir: &Path, name: &str, key: &[u8; 32]) -> Result<(), CoreError> {
    write_atomic(&dir.join(name), key, Privacy::OwnerOnly)?;
    Ok(())
}

/// Seeds for a new profile.
#[derive(Clone, Copy)]
pub struct NewKeys {
    /// Device key seed.
    pub device: [u8; 32],
    /// Transport secret.
    pub transport: [u8; 32],
}

impl NewKeys {
    /// Fresh keys from OS randomness.
    pub fn generate() -> Result<NewKeys, CoreError> {
        let r = || pooch_crypto::random_bytes::<32>().map_err(|_| CoreError::NoRandomness);
        Ok(NewKeys {
            device: r()?,
            transport: r()?,
        })
    }
}

/// In `statements.kv`, before the ID of a signer: which membership entries
/// nobody here can know any more what they had said about. Each statement is
/// under its own ID, which is shorter.
const FORGOTTEN: u8 = b'f';

/// The same before the ID of a signer and the key of a device: the number of
/// a statement that wasn't taken in.
const MISSED: u8 = b'm';

/// The same: that device contradicted itself.
const FORKED: u8 = b'k';

fn read_chain(key: &[u8]) -> Option<pooch_log::Chain> {
    let (signer, device) = key.split_first_chunk::<32>()?;
    let device = pooch_crypto::PublicKey(device.try_into().ok()?);
    Some((Hash(*signer), device))
}

fn read_missed(key: &[u8], seq: &[u8]) -> Option<(pooch_log::Chain, u64)> {
    Some((read_chain(key)?, u64::from_le_bytes(seq.try_into().ok()?)))
}

/// All of them if there is nothing, or something that can't be read.
fn read_forgotten(bytes: &[u8]) -> Option<BTreeSet<Hash>> {
    let (ids, rest) = bytes.as_chunks::<32>();
    (!ids.is_empty() && rest.is_empty()).then(|| ids.iter().map(|b| Hash(*b)).collect())
}

/// Spike 8: opens `statements.kv` and hands every statement in it back to
/// the store (kept before, so only signatures are checked again). Also
/// whether that was all: a part of the file may be damaged.
fn open_statements(
    dir: &Path,
    store: &mut CommunityStore,
    device: [u8; 32],
) -> Result<(KvStore, bool), CoreError> {
    let (kv, repair) = KvStore::open(&dir.join("statements.kv"))?;
    store.signs_with(SigningKey::from_seed(device).public());
    let (mut kept, mut readable) = (Vec::new(), true);
    let mut forked = Vec::new();
    for (key, bytes) in kv.map() {
        if let Some((&FORGOTTEN, signer)) = key.split_first()
            && let Ok(signer) = <[u8; 32]>::try_from(signer)
        {
            store.restore_forgotten(Hash(signer), read_forgotten(bytes));
            continue;
        }
        if let Some((&MISSED, chain)) = key.split_first()
            && let Some((chain, seq)) = read_missed(chain, bytes)
        {
            store.restore_missed(chain, seq);
            continue;
        }
        if let Some((&FORKED, chain)) = key.split_first()
            && let Some(chain) = read_chain(chain)
        {
            forked.push(chain);
            continue;
        }
        match StatementDelta::decode(bytes) {
            Ok(d) => kept.push(d),
            Err(_) => readable = false,
        }
    }
    let whole = store.restore_statements(kept) && readable && repair.is_none();
    forked.into_iter().for_each(|c| store.restore_forked(c));
    Ok((kv, whole))
}

impl Profile {
    /// This profile's keys, for a recovery that keeps them (spike 17).
    pub(crate) fn keys(&self) -> Result<NewKeys, CoreError> {
        Ok(NewKeys {
            device: read_key(&self.dir, "device.key")?,
            transport: self.transport_secret,
        })
    }

    /// Creates a profile directory with keys, settings and the first
    /// entries (`records[0]` must be the community genesis). `code` is the
    /// recovery code whose public half is in this identity's first entry,
    /// to wait here until it is saved (spike 17).
    pub fn create(
        dir: &Path,
        config: ProfileConfig,
        keys: NewKeys,
        records: &[Vec<u8>],
        code: Option<&pooch_auth::RecoveryCode>,
    ) -> Result<(Profile, CommunityStore), CoreError> {
        pooch_store::files::create_dir_private(dir)?;
        // Two programs can be joining at once. The look comes after the
        // lock, so that the second one can't put its code into the first
        // one's profile.
        let lock = ProfileLock::acquire(dir);
        if dir.join("profile.json").exists() {
            return Err(CoreError::AlreadyExists(dir.to_path_buf()));
        }
        let lock = lock?;
        // Before profile.json: a crash in between must not leave a member
        // without the code that is in their first entry.
        crate::recovery::keep_waiting(dir, code)?;
        write_key(dir, "device.key", &keys.device)?;
        write_key(dir, "transport.key", &keys.transport)?;
        let opened = FileLog::open(&dir.join("entries.log"))?;
        let mut log = opened.log;
        let refs: Vec<&[u8]> = records.iter().map(Vec::as_slice).collect();
        log.append(&refs)?;
        let mut store = build_store(records)?;
        let (statements, statements_whole) = open_statements(dir, &mut store, keys.device)?;
        let p = Profile {
            dir: dir.to_path_buf(),
            config,
            device: SigningKey::from_seed(keys.device),
            transport_secret: keys.transport,
            log,
            statements,
            statements_whole,
            unwritten: BTreeMap::new(),
            #[cfg(test)]
            disk_is_full: false,
            lock: Some(lock),
            repair: None,
        };
        // Written last: a directory without profile.json is an unfinished
        // creation, and `open` says so.
        p.save_config()?;
        Ok((p, store))
    }

    /// Lets go of the profile lock, so a simulated restart can open the
    /// profile again while this copy (about to be dropped) still exists.
    pub(crate) fn release_lock(&mut self) {
        self.lock = None;
    }

    /// Opens and locks an existing profile, replaying its entries.
    pub fn open(dir: &Path) -> Result<(Profile, CommunityStore), CoreError> {
        let config = read_config(dir)?;
        let lock = ProfileLock::acquire(dir)?;
        let device_seed = read_key(dir, "device.key")?;
        let transport_secret = read_key(dir, "transport.key")?;
        let opened = FileLog::open(&dir.join("entries.log"))?;
        let mut store = build_store(&opened.records)?;
        let (statements, statements_whole) = open_statements(dir, &mut store, device_seed)?;
        Ok((
            Profile {
                dir: dir.to_path_buf(),
                config,
                device: SigningKey::from_seed(device_seed),
                transport_secret,
                log: opened.log,
                statements,
                statements_whole,
                unwritten: BTreeMap::new(),
                #[cfg(test)]
                disk_is_full: false,
                lock: Some(lock),
                repair: opened.repair,
            },
            store,
        ))
    }

    /// Spike 8: records changes to the statements the store keeps. Call
    /// before sending anything that depends on them: a signer that sent a
    /// statement and has lost it uses its number again, and looks like a
    /// liar. So what couldn't be written is tried again, and nothing may go
    /// out before that.
    ///
    /// Not all in one transaction: whoever is an admin can make many long
    /// ones at once. What is to be kept comes first, earlier numbers before
    /// later ones, so what each one builds on is always there. What goes comes
    /// last, after the note that it is gone.
    pub fn persist_statements(&mut self, changes: Vec<StatementChange>) -> Result<(), CoreError> {
        self.unwritten.extend(changes.into_iter().map(|c| match &c {
            StatementChange::Keep(d) => (d.id(), c),
            StatementChange::Drop(id) => (*id, c),
            StatementChange::Forgotten(signer, _) => (*signer, c),
            StatementChange::Missed((signer, device), _) => {
                let key = [signer.0, device.0].concat();
                (pooch_crypto::hash_blake3(&key), c)
            }
            StatementChange::Forked((signer, device)) => {
                let key = [&[FORKED][..], &signer.0, &device.0].concat();
                (pooch_crypto::hash_blake3(&key), c)
            }
        }));
        while !self.unwritten.is_empty() {
            let mut order: Vec<_> = self.unwritten.iter().collect();
            order.sort_by_key(|(_, c)| match c {
                StatementChange::Keep(d) => (0, d.seq()),
                StatementChange::Forgotten(..)
                | StatementChange::Missed(..)
                | StatementChange::Forked(_) => (1, 0),
                StatementChange::Drop(_) => (2, 0),
            });
            let (mut ops, mut ids, mut size) = (Vec::new(), Vec::new(), 0);
            for (id, c) in order {
                ops.push(match c {
                    StatementChange::Keep(d) => {
                        let bytes = d.encode();
                        size += bytes.len();
                        KvOp::Put(id.0.to_vec(), bytes.into())
                    }
                    StatementChange::Drop(_) => KvOp::Delete(id.0.to_vec()),
                    StatementChange::Forgotten(signer, about) => {
                        let key = [&[FORGOTTEN][..], &signer.0].concat();
                        let ids: Vec<u8> = about.iter().flatten().flat_map(|e| e.0).collect();
                        size += ids.len();
                        KvOp::Put(key, ids.into())
                    }
                    StatementChange::Missed((signer, device), seq) => {
                        let key = [&[MISSED][..], &signer.0, &device.0].concat();
                        KvOp::Put(key, seq.to_le_bytes()[..].into())
                    }
                    StatementChange::Forked((signer, device)) => {
                        let key = [&[FORKED][..], &signer.0, &device.0].concat();
                        KvOp::Put(key, [][..].into())
                    }
                });
                ids.push(*id);
                if size > ONE_WRITE {
                    break;
                }
            }
            self.statements.commit(ops)?;
            for id in ids {
                self.unwritten.remove(&id);
            }
        }
        // Whoever makes much of it would otherwise fill the memory at the next
        // start. (All of it is on the disk, whatever becomes of this.)
        let _ = self.statements.compact_over(2);
        Ok(())
    }

    /// For [`pooch_sync::NodeConfig::stated`]: the last number that this
    /// device may have used, if its last statements aren't here. Saves
    /// nothing by itself.
    pub fn stated(&mut self, store: &CommunityStore) -> u64 {
        let me = self.device.public();
        let mine = store.statements().any(|s| s.device == me);
        let stated = &mut self.config.stated;
        stated.lost |= stated.upto > 0 && !(mine && self.statements_whole);
        if stated.lost { stated.upto } else { 0 }
    }

    /// Notes which numbers `node` has used. Call before sending anything.
    pub fn note_stated(&mut self, node: &pooch_sync::SyncNode) -> Result<(), CoreError> {
        let Some(last) = node.last_statement() else {
            return Ok(());
        };
        let mut now = self.config.stated;
        if last.seq > now.upto {
            now.upto = last.seq + STMT_BLOCK;
        }
        if !node.store().has_statement(&last.id()) {
            now.lost = true;
        } else if last.seq > node.config().stated {
            now.lost = false;
        }
        if now != self.config.stated {
            let before = std::mem::replace(&mut self.config.stated, now);
            if let Err(e) = self.save_config() {
                // Tried again before anything goes out.
                self.config.stated = before;
                return Err(e);
            }
        }
        Ok(())
    }

    /// Spike 8: how many statements are kept on disk.
    pub fn statements_kept(&self) -> usize {
        let ids = self.statements.map().keys();
        ids.filter(|id| id.len() == 32).count()
    }

    /// The directory.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Saves `profile.json` atomically.
    pub fn save_config(&self) -> Result<(), CoreError> {
        let json = serde_json::to_vec_pretty(&self.config)
            .map_err(|e| CoreError::corrupt(&self.dir, &e.to_string()))?;
        write_atomic(&self.dir.join("profile.json"), &json, Privacy::Normal)?;
        Ok(())
    }

    /// Appends entries durably.
    pub fn persist(&mut self, records: &[Vec<u8>]) -> Result<(), CoreError> {
        #[cfg(test)]
        if std::mem::take(&mut self.disk_is_full) {
            return Err(CoreError::corrupt("entries.log", "no room (test)"));
        }
        let refs: Vec<&[u8]> = records.iter().map(Vec::as_slice).collect();
        self.log.append(&refs)?;
        Ok(())
    }

    /// Reads a host's invite book.
    pub fn read_invites(&self) -> Result<pooch_invite::record::InviteBook, CoreError> {
        let p = self.dir.join("invites.cbor");
        match read_optional(&p)? {
            None => Ok(Default::default()),
            Some(b) => pooch_invite::record::InviteBook::decode(&b)
                .map_err(|e| CoreError::corrupt(&p, &e.to_string())),
        }
    }

    /// Saves a host's invite book (owner-only: it holds proof keys).
    pub fn write_invites(&self, book: &pooch_invite::record::InviteBook) -> Result<(), CoreError> {
        write_atomic(
            &self.dir.join("invites.cbor"),
            &book.encode(),
            Privacy::OwnerOnly,
        )?;
        Ok(())
    }
}

/// Rebuilds a store from log records (genesis first, then insertion
/// order). Records that no longer insert are skipped: sync fetches them
/// again. The store refuses plaintext content (spike 4).
pub fn build_store(records: &[Vec<u8>]) -> Result<CommunityStore, CoreError> {
    let first = records.first().ok_or(CoreError::EmptyLog)?;
    let mut store = CommunityStore::new(first).map_err(|e| CoreError::Corrupt {
        what: "entries.log".into(),
        detail: format!("{e:?}"),
    })?;
    store.require_sealed();
    for r in &records[1..] {
        let _ = store.insert(r);
    }
    Ok(store)
}
