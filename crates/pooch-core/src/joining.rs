//! Joining takes more than one try.
//!
//! The first dial can fail for reasons that pass: the host is still
//! starting, the Wi-Fi was just switched on, or macOS is asking whether
//! Pooch may use the local network. So an [`Enroll`](crate::member::Enroll)
//! goes on dialling until its time is up (`Tries`); only the server's own
//! refusal ends it sooner.
//!
//! The connection can also drop in the middle: the server has added the
//! joiner, and its answer never arrives. Asking again as somebody new
//! would leave a member nobody is behind, and a link that works once would
//! be used up. So the identity made for a join is kept (`Unfinished`,
//! owner-only, next to the communities) from before it is sent until the
//! join is over. The next try, now or after a restart, first signs in as
//! that identity. If the server doesn't know it, the request never
//! arrived, and it is sent again.
//!
//! A person's recovery code (spike 17) belongs to that identity for good:
//! its public half is in the identity's first entry. So the two are made
//! together, kept in the same file, and only ever used together. When the
//! join is over, the code waits in the new profile or is erased.

use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};

use pooch_auth::RecoveryCode;
use pooch_crypto::{SigningKey, wipe};
use pooch_group::{Config, Engine};
use pooch_invite::Invite;
use pooch_store::files::{Privacy, create_dir_private, read_optional, write_atomic};
use pooch_store::paths;
use pooch_wire::body::Body;
use pooch_wire::codec::{Dec, Enc};
use pooch_wire::{SignedEntry, WireError};

use crate::entries::now_secs;
use crate::error::CoreError;
use crate::profile::ServerInfo;

/// Ticks between a failed dial and the next one (2 s).
const REDIAL_AFTER: u64 = 40;
/// Ticks without any word on a dial before trying again (15 s; the
/// transport itself gives up sooner and says so).
const NO_WORD: u64 = 300;

// ---------------------------------------------------------------------------
// When to dial
// ---------------------------------------------------------------------------

/// When to dial next, and where the request stands.
#[derive(Debug)]
pub(crate) struct Tries {
    tick: u64,
    /// The next dial; `None` while connected.
    due: Option<u64>,
    /// A join request went out and wasn't answered: the server may have
    /// added us.
    pub(crate) asked: bool,
    /// Signing in to find out if it did.
    pub(crate) finding_out: bool,
    /// Why the last dial failed (for `--verbose`).
    last: String,
}

impl Tries {
    pub(crate) fn new() -> Tries {
        Tries {
            tick: 0,
            due: Some(0),
            asked: false,
            finding_out: false,
            last: "no answer yet".into(),
        }
    }

    /// One tick. True: dial now.
    pub(crate) fn tick(&mut self) -> bool {
        self.tick += 1;
        let now = self.due.is_some_and(|t| self.tick >= t);
        if now {
            self.due = Some(self.tick + NO_WORD);
        }
        now
    }

    pub(crate) fn connected(&mut self) {
        self.due = None;
    }

    pub(crate) fn gone(&mut self, why: String) {
        self.last = why;
        self.finding_out = false;
        self.due = Some(self.tick + REDIAL_AFTER);
    }

    /// The error when the time is up.
    pub(crate) fn gave_up(&self, scope: LinkScope) -> CoreError {
        if self.due.is_none() {
            return CoreError::Timeout("the community to answer");
        }
        CoreError::Unreachable {
            scope,
            detail: format!("could not reach the community's server: {}", self.last),
        }
    }
}

// ---------------------------------------------------------------------------
// Where a link works
// ---------------------------------------------------------------------------

/// From where the addresses in an invite can be reached at all.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum LinkScope {
    /// Only on the computer that hosts the community.
    ThisComputer,
    /// Only on the host's own network.
    HomeNetwork,
    /// Perhaps from anywhere.
    Anywhere,
}

fn scope_of_ip(ip: IpAddr) -> LinkScope {
    let home = match ip {
        IpAddr::V4(v4) => v4.is_private() || v4.is_link_local(),
        IpAddr::V6(v6) => v6.is_unique_local() || v6.is_unicast_link_local(),
    };
    if ip.is_loopback() {
        LinkScope::ThisComputer
    } else if home {
        LinkScope::HomeNetwork
    } else {
        // Also 100.64.0.0/10: carriers use it, but so do private networks
        // that span places (Tailscale).
        LinkScope::Anywhere
    }
}

fn scope_of_url(url: &str) -> LinkScope {
    let host = url.split_once("://").map_or(url, |(_, rest)| rest);
    let host = host.split('/').next().unwrap_or_default();
    if let Ok(a) = host.parse::<SocketAddr>() {
        return scope_of_ip(a.ip());
    }
    let name = host.split(':').next().unwrap_or_default();
    if let Ok(ip) = name.parse::<IpAddr>() {
        scope_of_ip(ip)
    } else if name == "localhost" {
        LinkScope::ThisComputer
    } else if name.ends_with(".local") {
        LinkScope::HomeNetwork
    } else {
        LinkScope::Anywhere
    }
}

/// From where `server` can be reached, going by the addresses a dial
/// tries: the first relay and every direct one.
pub fn link_scope(server: &ServerInfo) -> LinkScope {
    let direct = server
        .direct
        .iter()
        .filter_map(|a| a.parse::<SocketAddr>().ok())
        .map(|a| scope_of_ip(a.ip()));
    server
        .relays
        .first()
        .map(|r| scope_of_url(r))
        .into_iter()
        .chain(direct)
        .max()
        .unwrap_or(LinkScope::Anywhere)
}

// ---------------------------------------------------------------------------
// The identity of an unfinished join
// ---------------------------------------------------------------------------

/// The version of the kept file. Nobody goes on from another one: the join
/// starts over.
const VERSION: u64 = 2;

/// The identity made for a join that hasn't ended.
#[derive(Debug)]
pub(crate) struct Unfinished {
    pub(crate) genesis: Vec<u8>,
    pub(crate) key_package: Vec<u8>,
    pub(crate) engine: Engine,
    /// The code whose public half is in `genesis`; an agent has none.
    pub(crate) code: Option<RecoveryCode>,
}

/// Where an unfinished join is kept, and the key that goes with it.
#[derive(Clone)]
pub(crate) struct Keep {
    data: PathBuf,
    file: PathBuf,
    device: [u8; 32],
    expires_at: u64,
}

// (Never the key.)
impl std::fmt::Debug for Keep {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Keep")
            .field("file", &self.file)
            .finish_non_exhaustive()
    }
}

struct Record {
    expires_at: u64,
    device: [u8; 32],
    genesis: Vec<u8>,
    key_package: Vec<u8>,
    group_state: Vec<u8>,
    code: Option<RecoveryCode>,
}

/// Holds the code and the key: wipe it after use.
fn encode(r: &Record) -> Vec<u8> {
    let code = r.code.as_ref().map_or(&[][..], |c| &c.as_bytes()[..]);
    let mut e = Enc::new();
    // The code comes last: nothing makes the buffer grow after it, which
    // would leave a copy behind in the old one.
    e.array(7)
        .u64(VERSION)
        .u64(r.expires_at)
        .bytes(&r.device)
        .bytes(&r.genesis)
        .bytes(&r.key_package)
        .bytes(&r.group_state)
        .bytes(code);
    e.into_bytes()
}

// (Not `decode_canonical`, which would leave another copy of the code in
// memory. Nobody else's bytes are read here.)
fn decode(bytes: &[u8]) -> Result<Record, WireError> {
    let length = |_| WireError::Shape("key length".into());
    let mut d = Dec::new(bytes);
    d.array_of(7)?;
    let v = d.u64()?;
    if v != VERSION {
        return Err(WireError::Shape(format!("unfinished join version {v}")));
    }
    let r = Record {
        expires_at: d.u64()?,
        device: d.bytes()?.try_into().map_err(length)?,
        genesis: d.bytes()?.to_vec(),
        key_package: d.bytes()?.to_vec(),
        group_state: d.bytes()?.to_vec(),
        code: match d.bytes()? {
            [] => None,
            b => {
                let mut secret: [u8; 16] = b.try_into().map_err(length)?;
                let code = RecoveryCode::from_bytes(secret);
                wipe(&mut secret);
                Some(code)
            }
        },
    };
    d.finish()?;
    Ok(r)
}

/// What is kept at `path`, if anything is. One that makes no sense, or has
/// another version, is [`CoreError::Corrupt`].
fn read(path: &Path) -> Result<Option<Record>, CoreError> {
    let Some(mut b) = read_optional(path)? else {
        return Ok(None);
    };
    let r = decode(&b).map_err(|e| CoreError::corrupt(path, &e.to_string()));
    wipe(&mut b);
    r.map(Some)
}

impl Record {
    /// Whether the parts belong together: the first entry was signed with
    /// this device key, and has the public half of this very code in the
    /// community of `server`. A person has one, an agent none.
    fn fits(&self, server: &[u8; 32], agent: bool) -> bool {
        let Ok(g) = SignedEntry::decode(&self.genesis) else {
            return false;
        };
        let g = g.entry();
        let Ok(Body::IdentityGenesis(b)) = Body::decode(g.kind, &g.body) else {
            return false;
        };
        let public = self.code.as_ref().map(|c| c.key_for(server).public());
        g.device == SigningKey::from_seed(self.device).public()
            && b.recovery() == public
            && public.is_none() == agent
    }

    /// The folder of the profile a person gets when this join succeeds.
    fn me_dir(&self, data: &Path) -> Option<PathBuf> {
        self.code.as_ref()?;
        let g = SignedEntry::decode(&self.genesis).ok()?;
        Some(paths::me_dir(data, &g.entry().community.to_hex()))
    }
}

pub(crate) fn folder(data: &Path) -> PathBuf {
    data.join("joining")
}

/// The files of joins that haven't ended, for the doctor: they hold keys.
pub(crate) fn kept(data: &Path) -> Vec<PathBuf> {
    let all = std::fs::read_dir(folder(data)).into_iter().flatten();
    let mut all: Vec<PathBuf> = all.flatten().map(|f| f.path()).collect();
    all.sort();
    all
}

/// The join kept at `file` is over: takes away every secret it left. After
/// one that went well, the code is in the profile, and stays there.
fn end(data: &Path, file: &Path) {
    // Pooch may have stopped while it was making the profile.
    if let Some(me) = read(file).ok().flatten().and_then(|r| r.me_dir(data)) {
        crate::recovery::erase_unused(&me);
    }
    if crate::recovery::erase_file(file).is_err() {
        let _ = std::fs::remove_file(file);
    }
}

impl Keep {
    /// For joining under `data` with this invite to the community whose
    /// server has the address key `server`, as a person or as the agent
    /// called `agent`. `device` is the key to use if no join with it was
    /// left unfinished; [`Keep::device`] is the one to go on with. Fails if
    /// the invite has expired, which is the end of such a join.
    pub(crate) fn open(
        data: &Path,
        invite: &Invite,
        server: &[u8; 32],
        agent: Option<&str>,
        device: [u8; 32],
    ) -> Result<(Keep, Option<Unfinished>), CoreError> {
        let now = now_secs();
        forget_old(data, now);
        invite.check_fresh(now)?;
        // (An agent's name can hold anything: hash it.)
        let who = agent.map_or(String::new(), |a| {
            let h = pooch_crypto::hash_blake3(a.as_bytes()).to_hex();
            format!("-{}", &h[..16])
        });
        let name = format!("{}{who}.cbor", pooch_crypto::to_hex(&invite.secret.id()));
        let mut keep = Keep {
            data: data.to_path_buf(),
            file: folder(data).join(name),
            device,
            expires_at: invite.expires_at,
        };
        // (One that can't be read just now may still be good: starting over
        // would leave the identity in it to nobody. So that is an error.)
        let r = match read(&keep.file) {
            Ok(Some(r)) => r,
            Ok(None) | Err(CoreError::Corrupt { .. }) => return Ok((keep, None)),
            Err(e) => return Err(e),
        };
        let engine = Engine::decode(&r.group_state, Config::default()).ok();
        let Some(engine) = engine.filter(|_| r.fits(server, agent.is_some())) else {
            // No use: start over.
            keep.forget();
            return Ok((keep, None));
        };
        keep.device = r.device;
        let before = Unfinished {
            genesis: r.genesis,
            key_package: r.key_package,
            engine,
            code: r.code,
        };
        Ok((keep, Some(before)))
    }

    /// The device key to join with.
    pub(crate) fn device(&self) -> [u8; 32] {
        self.device
    }

    /// Writes it down, before the request that uses it goes out. `code` is
    /// the one whose public half is in `genesis`.
    pub(crate) fn save(
        &self,
        genesis: &[u8],
        key_package: &[u8],
        engine: &Engine,
        code: Option<&RecoveryCode>,
    ) -> Result<(), CoreError> {
        let mut bytes = encode(&Record {
            expires_at: self.expires_at,
            device: self.device,
            genesis: genesis.to_vec(),
            key_package: key_package.to_vec(),
            group_state: engine.encode().map_err(|_| CoreError::NoRandomness)?,
            code: code.cloned(),
        });
        let written = create_dir_private(&folder(&self.data))
            .and_then(|()| write_atomic(&self.file, &bytes, Privacy::OwnerOnly));
        wipe(&mut bytes);
        Ok(written?)
    }

    /// The join is over. (If the file stays, [`forget_old`] tries again.)
    pub(crate) fn forget(&self) {
        end(&self.data, &self.file);
    }

    /// The join ended with this error. The server's refusal is the end of
    /// it. Anything else isn't: it may have let us in, and the next try
    /// finds out. Nor is being asked to update Pooch first.
    pub(crate) fn failed(&self, e: &CoreError) {
        if matches!(e, CoreError::Refused { code, .. } if code != crate::host::APP_TOO_OLD) {
            self.forget();
        }
    }
}

/// Removes what is left of joins that are over: the link has expired, or
/// the person is in and Pooch stopped before it could tidy up. For the
/// start of a program, and now and then while one runs.
pub fn forget_old(data: &Path, now: u64) {
    for path in kept(data) {
        let over = match read(&path) {
            Ok(Some(r)) => {
                let me = r.me_dir(data);
                now >= r.expires_at || me.is_some_and(|d| d.join("profile.json").exists())
            }
            Err(CoreError::Corrupt { .. }) => !being_written(&path),
            _ => false,
        };
        if over {
            end(data, &path);
        }
    }
}

/// Whether another program may be writing this file right now: a temporary
/// one ([`write_atomic`]) that isn't a minute old. An older one was left by
/// a crash.
fn being_written(path: &Path) -> bool {
    let name = path.file_name().unwrap_or_default();
    let written = std::fs::metadata(path).and_then(|m| m.modified());
    name.to_string_lossy().starts_with('.')
        && written.is_ok_and(|t| t.elapsed().is_ok_and(|d| d.as_secs() < 60))
}

#[cfg(test)]
pub(crate) mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use pooch_wire::body::IdentityGenesis;

    const SERVER: [u8; 32] = [7; 32];

    fn invite(expires_at: u64) -> Invite {
        Invite {
            community: pooch_wire::Hash([3; 32]),
            transports: vec![pooch_invite::TransportDial::Iroh(pooch_invite::IrohDial {
                endpoint: SERVER,
                relays: vec!["http://127.0.0.1:1".into()],
                direct: Vec::new(),
            })],
            backups: Vec::new(),
            secret: pooch_invite::InviteSecret::generate().unwrap(),
            expires_at,
            max_uses: None,
        }
    }

    /// An unfinished join under `data`, as [`Enroll`](crate::member::Enroll)
    /// leaves it. Returns its code.
    fn unfinished(data: &Path, i: &Invite, agent: Option<&str>) -> Option<RecoveryCode> {
        // Past `Keep::open`, which wouldn't take an expired invite.
        let (keep, _) = Keep::open(
            data,
            &Invite {
                expires_at: u64::MAX,
                ..i.clone()
            },
            &SERVER,
            agent,
            [5; 32],
        )
        .unwrap();
        let keep = Keep {
            expires_at: i.expires_at,
            ..keep
        };
        let code = agent.is_none().then(|| RecoveryCode::generate().unwrap());
        let whose = match &code {
            Some(c) => IdentityGenesis::Person {
                recovery: c.key_for(&SERVER).public(),
            },
            None => IdentityGenesis::Agent {
                of: pooch_wire::Hash([9; 32]),
            },
        };
        let key = SigningKey::from_seed([5; 32]);
        let c = i.community;
        let g = crate::entries::identity_genesis(&key, c, &[c], whose, 1);
        let mut engine = Engine::new(c, g.id(), &key, Config::default()).unwrap();
        let kp = crate::group::joiner_key_package(&mut engine, &key, &g, 1).unwrap();
        keep.save(g.bytes(), kp.bytes(), &engine, code.as_ref())
            .unwrap();
        code
    }

    fn reopen(
        data: &Path,
        i: &Invite,
        server: &[u8; 32],
        agent: Option<&str>,
    ) -> Option<Unfinished> {
        let (keep, before) = Keep::open(data, i, server, agent, [6; 32]).unwrap();
        let device = if before.is_some() { [5; 32] } else { [6; 32] };
        assert_eq!(keep.device(), device, "the key goes with the identity");
        before
    }

    #[test]
    fn an_unfinished_join_keeps_its_code_and_only_its_owner_can_read_it() {
        let d = tempfile::tempdir().unwrap();
        let i = invite(u64::MAX);
        let code = unfinished(d.path(), &i, None).unwrap();
        let [file] = &kept(d.path())[..] else {
            panic!("one file");
        };
        let private = pooch_store::files::check_private(file).unwrap();
        let exposed = matches!(private, pooch_store::files::PrivacyCheck::Exposed(_));
        assert!(!exposed, "{private:?}");
        let back = reopen(d.path(), &i, &SERVER, None).unwrap();
        assert!(!format!("{back:?}").contains(&format!("{:?}", code.as_bytes())));
        assert_eq!(back.code.unwrap().as_bytes(), code.as_bytes());
        // An agent has none, and is somebody else.
        assert!(unfinished(d.path(), &i, Some("robo")).is_none());
        assert_eq!(kept(d.path()).len(), 2);
        let robo = reopen(d.path(), &i, &SERVER, Some("robo")).unwrap();
        assert!(robo.code.is_none());
    }

    /// The code can't be handed out with an identity that has another in
    /// its first entry, whatever happened to the file.
    #[test]
    fn a_code_that_isnt_the_identitys_own_is_never_used() {
        type Change = fn(&mut Record);
        let changes: [(&str, Change); 4] = [
            ("another code", |r| {
                r.code = Some(RecoveryCode::generate().unwrap());
            }),
            ("no code", |r| r.code = None),
            ("another device", |r| r.device = [8; 32]),
            ("no identity", |r| r.genesis.truncate(40)),
        ];
        for (what, change) in changes {
            let d = tempfile::tempdir().unwrap();
            let i = invite(u64::MAX);
            unfinished(d.path(), &i, None);
            let file = kept(d.path()).remove(0);
            let mut r = read(&file).unwrap().unwrap();
            change(&mut r);
            std::fs::write(&file, encode(&r)).unwrap();
            assert!(reopen(d.path(), &i, &SERVER, None).is_none(), "{what}");
            assert!(kept(d.path()).is_empty(), "{what}: erased");
        }
        // The key is made for one server: by another's it isn't the same.
        let d = tempfile::tempdir().unwrap();
        let i = invite(u64::MAX);
        unfinished(d.path(), &i, None);
        assert!(reopen(d.path(), &i, &[1; 32], None).is_none());
    }

    /// Another version's, or nonsense.
    #[test]
    fn a_file_nobody_can_read_is_dropped_and_the_join_starts_over() {
        let d = tempfile::tempdir().unwrap();
        let i = invite(u64::MAX);
        unfinished(d.path(), &i, None);
        let file = kept(d.path()).remove(0);
        let mut other = std::fs::read(&file).unwrap();
        assert_eq!(u64::from(other[1]), VERSION);
        other[1] -= 1;
        for bytes in [&other[..], b"nonsense"] {
            std::fs::write(&file, bytes).unwrap();
            assert!(reopen(d.path(), &i, &SERVER, None).is_none());
            assert!(kept(d.path()).is_empty());
            // Also without another try.
            std::fs::write(&file, bytes).unwrap();
            forget_old(d.path(), 0);
            assert!(kept(d.path()).is_empty());
        }
    }

    #[test]
    fn an_expired_join_leaves_no_code_behind() {
        let d = tempfile::tempdir().unwrap();
        let i = invite(1000);
        unfinished(d.path(), &i, None);
        forget_old(d.path(), 999);
        assert_eq!(kept(d.path()).len(), 1, "not yet");
        // Pooch stopped while it was making the profile.
        let me = paths::me_dir(d.path(), &i.community.to_hex());
        create_dir_private(&me).unwrap();
        let code = read(&kept(d.path())[0]).unwrap().unwrap().code;
        crate::recovery::keep_waiting(&me, code.as_ref()).unwrap();
        // The person tries the link once more.
        let e = Keep::open(d.path(), &i, &SERVER, None, [6; 32]).unwrap_err();
        assert_eq!(e.code(), "invite.expired");
        assert!(kept(d.path()).is_empty());
        assert!(!me.join(crate::recovery::FILE).exists());
    }

    /// The same as people do it, without a restart that would tidy up.
    #[tokio::test]
    async fn trying_an_expired_link_again_erases_what_the_first_try_kept() {
        let d = tempfile::tempdir().unwrap();
        let i = invite(1000);
        unfinished(d.path(), &i, None);
        let who = crate::net::JoinAs::Person {
            device_name: "laptop".into(),
        };
        let limit = std::time::Duration::from_secs(5);
        let e = crate::net::join(d.path(), &i.to_link(), who, limit).await;
        assert_eq!(e.unwrap_err().code(), "invite.expired");
        assert!(kept(d.path()).is_empty());
    }

    /// A crash while the file was written leaves half of it under another
    /// name, perhaps with the code. That goes too, but not from under a
    /// program that is writing it.
    #[test]
    fn half_a_file_goes_once_nobody_can_be_writing_it() {
        let d = tempfile::tempdir().unwrap();
        create_dir_private(&folder(d.path())).unwrap();
        let half = folder(d.path()).join(".ab.cbor.tmp-12");
        std::fs::write(&half, "half").unwrap();
        forget_old(d.path(), 0);
        assert!(half.exists());
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(120);
        let f = std::fs::OpenOptions::new().write(true).open(&half).unwrap();
        f.set_modified(old).unwrap();
        drop(f);
        forget_old(d.path(), 0);
        assert!(!half.exists());
    }

    /// Pooch stopped between making the profile and tidying up, and the
    /// person never uses the link again.
    #[test]
    fn a_join_that_worked_is_tidied_up_later_and_its_code_stays_in_the_profile() {
        let d = tempfile::tempdir().unwrap();
        let i = invite(u64::MAX);
        let code = unfinished(d.path(), &i, None);
        let me = paths::me_dir(d.path(), &i.community.to_hex());
        create_dir_private(&me).unwrap();
        crate::recovery::keep_waiting(&me, code.as_ref()).unwrap();
        std::fs::write(me.join("profile.json"), "{}").unwrap();
        forget_old(d.path(), 0);
        assert!(kept(d.path()).is_empty());
        let there = std::fs::read(me.join(crate::recovery::FILE)).unwrap();
        assert_eq!(there, code.unwrap().as_bytes());
    }

    /// Two programs join the same community at once. The second one, with a
    /// code of its own, must not get at the first one's profile.
    #[test]
    fn the_code_of_a_second_join_never_gets_into_the_firsts_profile() {
        let d = tempfile::tempdir().unwrap();
        let [first, second] = [(); 2].map(|()| RecoveryCode::generate().unwrap());
        let make = || {
            let welcomed = crate::member::Welcomed {
                genesis: vec![1],
                statement_key: pooch_crypto::PublicKey([0; 32]),
                identity: pooch_wire::Hash([4; 32]),
                identity_genesis: None,
                key_package: None,
                group_state: None,
                mls_welcome_ok: false,
                recovery: Some(second.clone()),
            };
            let keys = crate::profile::NewKeys::generate().unwrap();
            let at = server(&[], &[]);
            crate::setup::create_member_profile(d.path(), &welcomed, at, keys, "x", None)
        };
        // The first one is in the middle of it.
        let lock = pooch_store::ProfileLock::acquire(d.path()).unwrap();
        crate::recovery::keep_waiting(d.path(), Some(&first)).unwrap();
        assert!(matches!(
            make(),
            Err(CoreError::Store(pooch_store::StoreError::Locked(_)))
        ));
        // It is done, and closed.
        std::fs::write(d.path().join("profile.json"), "{}").unwrap();
        drop(lock);
        assert!(matches!(make(), Err(CoreError::AlreadyExists(_))));
        let there = std::fs::read(d.path().join(crate::recovery::FILE)).unwrap();
        assert_eq!(there, first.as_bytes());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn the_doctor_looks_after_the_kept_file_too() {
        use pooch_doctor::KeyState;
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        unfinished(d.path(), &invite(u64::MAX), None);
        let file = kept(d.path()).remove(0);
        let mut opts = crate::doctor::DoctorOptions {
            data: d.path().to_path_buf(),
            source: pooch_store::paths::DataDirSource::Flag,
            check_server: false,
            port_mapping: false,
            tunnel: false,
            fix: false,
            make_invite: false,
        };
        let open = std::fs::Permissions::from_mode(0o644);
        std::fs::set_permissions(&file, open).unwrap();
        for (fix, want) in [
            (false, KeyState::Exposed(0o644)),
            (true, KeyState::Fixed(0o644)),
            (false, KeyState::Private),
        ] {
            opts.fix = fix;
            let (_, keys) = crate::doctor::gather(&opts).await.joining;
            assert_eq!(keys.len(), 1);
            assert_eq!(keys[0].1, want);
        }
    }

    #[test]
    fn only_a_refusal_for_good_ends_an_unfinished_join() {
        let refused = |code: &str| CoreError::Refused {
            code: code.into(),
            message: String::new(),
        };
        for (e, stays) in [
            (CoreError::Timeout("x"), true),
            (refused("app.too_old"), true),
            (refused("invite.used_up"), false),
            (crate::member::host_too_old(), false),
        ] {
            let d = tempfile::tempdir().unwrap();
            let i = invite(u64::MAX);
            unfinished(d.path(), &i, None);
            let (keep, _) = Keep::open(d.path(), &i, &SERVER, None, [6; 32]).unwrap();
            keep.failed(&e);
            assert_eq!(kept(d.path()).len(), usize::from(stays), "{e:?}");
        }
    }

    fn server(relays: &[&str], direct: &[&str]) -> ServerInfo {
        ServerInfo {
            endpoint: String::new(),
            relays: relays.iter().map(|s| s.to_string()).collect(),
            direct: direct.iter().map(|s| s.to_string()).collect(),
            statement_key: String::new(),
        }
    }

    #[test]
    fn a_link_with_only_home_addresses_is_known_as_such() {
        use LinkScope::*;
        for (relays, direct, want) in [
            (
                &["http://192.168.2.10:4000"][..],
                &["192.168.2.10:4001"][..],
                HomeNetwork,
            ),
            (&["http://[fd00::1]:4000"], &["[fe80::1]:4001"], HomeNetwork),
            (&["http://pc.local:4000"], &[], HomeNetwork),
            (&["http://127.0.0.1:1"], &["127.0.0.1:2"], ThisComputer),
            (&["http://localhost:1"], &["[::1]:2"], ThisComputer),
            // One public address is enough to try from elsewhere.
            (&["http://10.0.0.2:1"], &["81.2.3.4:2"], Anywhere),
            (&["http://relay.example:1/"], &["10.0.0.2:2"], Anywhere),
            // Tailscale's addresses work in more than one place.
            (&["http://100.70.1.2:1"], &[], Anywhere),
            (&[], &[], Anywhere),
        ] {
            assert_eq!(
                link_scope(&server(relays, direct)),
                want,
                "{relays:?} {direct:?}"
            );
        }
    }

    #[test]
    fn a_failed_dial_is_tried_again_and_a_silent_one_too() {
        let mut t = Tries::new();
        assert!(t.tick(), "at once");
        assert!(!t.tick());
        t.gone("refused".into());
        let waited = (1..).find(|_| t.tick()).unwrap();
        assert_eq!(waited, REDIAL_AFTER);
        let silent = (1..).find(|_| t.tick()).unwrap();
        assert_eq!(silent, NO_WORD);
        t.connected();
        assert!((0..2 * NO_WORD).all(|_| !t.tick()), "not while connected");
    }
}
