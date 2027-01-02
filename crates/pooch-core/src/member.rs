//! A member or agent, sans-IO.
//!
//! - [`Enroll`] is the first contact, before a profile exists: join with an
//!   invite, or sign in a freshly linked device. It ends with the
//!   community genesis from the host's `Welcome`, which is what a profile
//!   needs to start.
//! - [`MemberCore`] is a signed-in profile: it authenticates on every
//!   connection, syncs with the server, authors entries, and knows when
//!   the server has acknowledged them (a signed heads statement covers
//!   them).

use std::collections::{BTreeMap, VecDeque};

use pooch_crypto::{PublicKey, SigningKey};
use pooch_invite::{Invite, JoinTranscript, join_proof};
use pooch_log::{ChannelView, CommunityStore, EntryStatus, Invalid, LogStatus};
use pooch_sync::{NodeConfig, SyncNode};
use pooch_transport::{DialInfo, GoneReason, MAX_FRAME, PeerId, TransportEvent};
use pooch_wire::body::IdentityGenesis;
use pooch_wire::body::{
    AgentCap, AgentCaps, AgentCert, Body, ChannelScope, DeviceChange, Message, Scope, TaskSet,
    TaskStatus, ThreadOpen,
};
use pooch_wire::file::FileMsg;
use pooch_wire::{CommunityId, EntryId, IdentityId, LogId, SignedEntry};

use crate::control::{
    CH_CONTROL, CH_FILE, CH_SYNC, Control, Ended, LEVEL, MAX_APPEAL, PresenceStatus,
    device_auth_transcript,
};
use crate::entries::{identity_genesis, membership_entry, next_seq, now_ms};
use crate::error::CoreError;
use crate::files::member::MemberFiles;
use crate::group::{Groups, joiner_key_package};
use crate::host::{LINKS_FAILED, LINKS_NOT_ALLOWED};
use crate::joining::{Keep, LinkScope, Tries, Unfinished};
use crate::mail::{CH_MAIL, MailMsg};
use crate::outbox::Outbox;
use crate::places::{Calls, Place, Turn};
use crate::profile::Profile;
use crate::{Core, Out};
use pooch_group::Engine;

/// Ticks between reconnection attempts.
const RECONNECT_EVERY: u64 = 40;
/// Changes to the community of this device's own that may be unconfirmed by
/// the server. With more than that the app signs no further one.
pub(crate) const MAX_UNCONFIRMED: usize = 20;
/// Ticks [`MemberCore::check_again`] gives its one attempt (10 s).
const ONE_TRY: u64 = 200;
/// How long hanging up may take.
const HANG_UP: u64 = 20;

/// How an [`Enroll`] signs in.
#[derive(Debug)]
pub enum EnrollMode {
    /// A new identity, with an invite.
    Join {
        /// The invite.
        invite: Invite,
        /// Set for an agent: its owner.
        agent_of: Option<IdentityId>,
    },
    /// A device already added to `identity` (by `device_add`).
    Device {
        /// The identity.
        identity: IdentityId,
        /// The community.
        community: CommunityId,
    },
}

/// What the host's `Welcome` said.
#[derive(Clone, Debug)]
pub struct Welcomed {
    /// The community genesis entry.
    pub genesis: Vec<u8>,
    /// The heads-statement key.
    pub statement_key: PublicKey,
    /// Our identity.
    pub identity: IdentityId,
    /// Our `identity_genesis`, when we joined (seq 1).
    pub identity_genesis: Option<Vec<u8>>,
    /// Our `key_package` key-log entry, when we joined (seq 2).
    pub key_package: Option<Vec<u8>>,
    /// The group engine's state (holds the key package's private keys).
    pub group_state: Option<Vec<u8>>,
    /// True if the host's MLS Welcome was for our key package (it can be
    /// absent: then we join from the key log once the Commit is ordered).
    pub mls_welcome_ok: bool,
    /// The recovery code made when we joined, to be saved (spike 17).
    pub recovery: Option<pooch_auth::RecoveryCode>,
}

#[derive(Debug)]
enum EnrollState {
    Waiting,
    Done(Welcomed),
    Failed(CoreError),
}

/// The server doesn't know recovery codes (spike 17), so it can't take in
/// somebody who has one, nor read a recovery.
pub(crate) const HOST_TOO_OLD: &str = "host.too_old";
pub(crate) fn host_too_old() -> CoreError {
    CoreError::Refused {
        code: HOST_TOO_OLD.into(),
        message: "This community's server runs an older version of Pooch than you do, and has to be updated first. Nothing was changed.".into(),
    }
}

/// First contact with the host.
#[derive(Debug)]
pub struct Enroll {
    mode: EnrollMode,
    device: SigningKey,
    local: PeerId,
    server: DialInfo,
    state: EnrollState,
    out: VecDeque<Out>,
    genesis_sent: Option<Vec<u8>>,
    kp_sent: Option<Vec<u8>>,
    engine: Option<Engine>,
    /// The recovery code whose public half is in `genesis_sent` (people
    /// only, spike 17). The two are made together and never apart.
    code: Option<pooch_auth::RecoveryCode>,
    /// What the server on this connection says that it understands.
    server_level: u32,
    tries: Tries,
    scope: LinkScope,
    keep: Option<Keep>,
    /// What `keep` has to write down before anything goes out.
    unsaved: bool,
}

impl Enroll {
    /// Says from where the server's addresses can be reached, for the
    /// words when it can't be.
    pub(crate) fn within(mut self, scope: LinkScope) -> Enroll {
        self.scope = scope;
        self
    }

    /// Keeps the identity made for a join in `keep` until the join is
    /// over, and goes on with the one from `before`, if there is one (see
    /// [`crate::joining`]).
    pub(crate) fn keeping(mut self, keep: Keep, before: Option<Unfinished>) -> Enroll {
        self.keep = Some(keep);
        if let Some(b) = before {
            self.genesis_sent = Some(b.genesis);
            self.kp_sent = Some(b.key_package);
            self.engine = Some(b.engine);
            self.code = b.code;
            self.tries.asked = true;
        }
        self
    }

    /// The join request for an identity that has been made.
    fn join_request(&self, invite: &Invite, nonce: [u8; 32]) -> Option<Control> {
        let (genesis, kp) = (self.genesis_sent.as_ref()?, self.kp_sent.as_ref()?);
        let proof = join_proof(
            &invite.secret,
            &JoinTranscript {
                community: invite.community,
                host_peer: self.server.peer.0,
                joiner_peer: self.local.0,
                challenge: nonce,
                identity_genesis: genesis,
                key_package: kp,
            },
        );
        Some(Control::Join {
            invite_id: invite.secret.id(),
            proof,
            identity_genesis: genesis.clone(),
            key_package: kp.clone(),
        })
    }

    /// Signs in as `identity`.
    fn sign_in(&self, nonce: [u8; 32], community: CommunityId, identity: IdentityId) -> Control {
        let t = device_auth_transcript(
            &community,
            &self.server.peer.0,
            &self.local.0,
            &nonce,
            &identity,
        );
        Control::DeviceAuth {
            identity,
            device: self.device.public(),
            sig: self.device.sign(&t),
        }
    }

    /// The server said no. When we only signed in to find out whether our
    /// request had arrived, "I don't know you" isn't a refusal: ask again.
    fn refused(&mut self, code: String, message: String) {
        if self.tries.finding_out && code == "device.unknown" {
            self.tries.asked = false;
            self.tries.gone("the request hadn't arrived".into());
            self.out.push_back(Out::Disconnect(self.server.peer));
            return;
        }
        self.state = EnrollState::Failed(CoreError::Refused { code, message });
    }

    /// Starts first contact with the server at `server`.
    pub fn new(mode: EnrollMode, device: SigningKey, local: PeerId, server: DialInfo) -> Enroll {
        Enroll {
            mode,
            device,
            local,
            server,
            state: EnrollState::Waiting,
            out: VecDeque::new(),
            genesis_sent: None,
            kp_sent: None,
            engine: None,
            code: None,
            server_level: 0,
            tries: Tries::new(),
            scope: LinkScope::Anywhere,
            keep: None,
            unsaved: false,
        }
    }

    fn fail(&mut self, e: CoreError) {
        self.state = EnrollState::Failed(e);
    }

    /// The outcome, once there is one.
    pub fn result(&self) -> Option<Result<&Welcomed, &CoreError>> {
        match &self.state {
            EnrollState::Waiting => None,
            EnrollState::Done(w) => Some(Ok(w)),
            EnrollState::Failed(e) => Some(Err(e)),
        }
    }

    /// Takes the outcome.
    pub fn into_result(self) -> Result<Welcomed, CoreError> {
        match self.state {
            EnrollState::Done(w) => Ok(w),
            EnrollState::Failed(e) => Err(e),
            EnrollState::Waiting => Err(self.tries.gave_up(self.scope)),
        }
    }

    fn on_challenge(&mut self, nonce: [u8; 32], community: CommunityId, heads: Vec<EntryId>) {
        let reply = match &self.mode {
            EnrollMode::Join { invite, agent_of } => {
                if community != invite.community {
                    self.state = EnrollState::Failed(CoreError::Refused {
                        code: "invite.wrong_host".into(),
                        message: "The address in this invite leads to a different community. Ask for a new link.".into(),
                    });
                    return;
                }
                // It couldn't read our first entry. On every connection,
                // and before anything about us goes out.
                if self.server_level < LEVEL {
                    return self.fail(host_too_old());
                }
                if let Some(g) = self.genesis_sent.as_ref().filter(|_| self.tries.asked) {
                    // We asked before and heard nothing: are we in?
                    let me = pooch_crypto::hash_blake3(g);
                    self.tries.finding_out = true;
                    self.out.push_back(Out::Send {
                        to: self.server.peer,
                        bytes: self.sign_in(nonce, community, me).to_frame(),
                    });
                    return;
                }
                if self.genesis_sent.is_none() {
                    let ts = now_ms();
                    // Spike 17: a person's code is made here, because its
                    // public half can't be added later. Agents have none.
                    let whose = match *agent_of {
                        Some(of) => IdentityGenesis::Agent { of },
                        None => {
                            let code = match crate::recovery::new_code() {
                                Ok(c) => c,
                                Err(e) => return self.fail(e),
                            };
                            let recovery = code.key_for(&self.server.peer.0).public();
                            self.code = Some(code);
                            IdentityGenesis::Person { recovery }
                        }
                    };
                    let g = identity_genesis(&self.device, community, &heads, whose, ts);
                    // A real MLS KeyPackage, as a signed key-log entry; the
                    // join proof covers its bytes.
                    let mut engine = match Engine::new(
                        community,
                        g.id(),
                        &self.device,
                        pooch_group::Config::default(),
                    ) {
                        Ok(e) => e,
                        Err(_) => return self.fail(CoreError::NoRandomness),
                    };
                    let kp = match joiner_key_package(&mut engine, &self.device, &g, ts) {
                        Ok(kp) => kp,
                        Err(e) => return self.fail(e),
                    };
                    self.genesis_sent = Some(g.bytes().to_vec());
                    self.kp_sent = Some(kp.bytes().to_vec());
                    self.engine = Some(engine);
                    self.unsaved = true;
                }
                let Some(join) = self.join_request(invite, nonce) else {
                    return;
                };
                self.tries.asked = true;
                join
            }
            EnrollMode::Device {
                identity,
                community: want,
            } => {
                if &community != want {
                    self.state = EnrollState::Failed(CoreError::Refused {
                        code: "device.wrong_host".into(),
                        message: "That server hosts a different community.".into(),
                    });
                    return;
                }
                self.sign_in(nonce, community, *identity)
            }
        };
        self.out.push_back(Out::Send {
            to: self.server.peer,
            bytes: reply.to_frame(),
        });
    }
}

impl Core for Enroll {
    fn handle(&mut self, ev: TransportEvent) {
        if !matches!(self.state, EnrollState::Waiting) {
            return;
        }
        match ev {
            TransportEvent::Frame { from, frame } if from == self.server.peer => {
                let b = frame.as_bytes();
                if b.first() != Some(&CH_CONTROL) {
                    return;
                }
                match Control::decode(&b[1..]) {
                    Ok(Control::Level { level }) => {
                        self.server_level = level;
                        self.out.push_back(Out::Send {
                            to: self.server.peer,
                            bytes: Control::Level { level: LEVEL }.to_frame(),
                        });
                    }
                    Ok(Control::Challenge {
                        nonce,
                        community,
                        heads,
                    }) => self.on_challenge(nonce, community, heads),
                    Ok(Control::Welcome {
                        genesis,
                        statement_key,
                        identity,
                        mls_welcome,
                    }) => {
                        let expected_c = match &self.mode {
                            EnrollMode::Join { invite, .. } => invite.community,
                            EnrollMode::Device { community, .. } => *community,
                        };
                        let expected_id = match (&self.mode, &self.genesis_sent) {
                            (EnrollMode::Join { .. }, Some(g)) => pooch_crypto::hash_blake3(g),
                            (EnrollMode::Device { identity, .. }, _) => *identity,
                            _ => identity,
                        };
                        if pooch_crypto::hash_blake3(&genesis) != expected_c
                            || identity != expected_id
                        {
                            self.state = EnrollState::Failed(CoreError::Refused {
                                code: "welcome.mismatch".into(),
                                message: "The community's answer didn't match the invite. Ask for a new link.".into(),
                            });
                            return;
                        }
                        // A Welcome, when the host sends one, must be for
                        // our key package: anything else is a host error.
                        let mls_welcome_ok = match &self.engine {
                            Some(e) if !mls_welcome.is_empty() => {
                                if !e.welcome_is_for_me(&mls_welcome) {
                                    self.state = EnrollState::Failed(CoreError::Refused {
                                        code: "welcome.wrong_keys".into(),
                                        message: "The community's encryption welcome wasn't for this device. Ask for a new link.".into(),
                                    });
                                    return;
                                }
                                true
                            }
                            _ => false,
                        };
                        let group_state = match self.engine.as_ref().map(Engine::encode) {
                            Some(Ok(b)) => Some(b),
                            Some(Err(_)) => {
                                self.state = EnrollState::Failed(CoreError::NoRandomness);
                                return;
                            }
                            None => None,
                        };
                        self.state = EnrollState::Done(Welcomed {
                            genesis,
                            statement_key,
                            identity,
                            identity_genesis: self.genesis_sent.clone(),
                            key_package: self.kp_sent.clone(),
                            group_state,
                            mls_welcome_ok,
                            recovery: self.code.take(),
                        });
                    }
                    Ok(Control::Refused { code, message }) => self.refused(code, message),
                    _ => {}
                }
            }
            TransportEvent::PeerUp { peer, .. } if peer == self.server.peer => {
                // Every connection says it anew: the server may have been
                // changed since the last one.
                self.server_level = 0;
                self.tries.connected();
            }
            // Not the end: the next tick that is due dials again.
            TransportEvent::PeerGone { peer, reason } if peer == self.server.peer => {
                self.tries.gone(format!("{reason:?}"));
            }
            _ => {}
        }
    }

    fn on_tick(&mut self) {
        if matches!(self.state, EnrollState::Waiting) && self.tries.tick() {
            self.out.push_back(Out::Connect(self.server.clone()));
        }
    }

    fn drain(&mut self) -> Result<Vec<Out>, CoreError> {
        // The identity and its code first: once the request is out, the
        // server may know it. If that fails, nothing goes out.
        if self.unsaved
            && let (Some(k), Some(g), Some(kp), Some(e)) =
                (&self.keep, &self.genesis_sent, &self.kp_sent, &self.engine)
        {
            k.save(g, kp, e, self.code.as_ref())?;
        }
        self.unsaved = false;
        Ok(self.out.drain(..).collect())
    }
}

/// Where a member stands with the server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AuthState {
    /// Not connected.
    Offline,
    /// Connected, waiting for the challenge or the welcome.
    Authenticating,
    /// Signed in and syncing.
    Ready,
    /// The server refused us.
    Refused {
        /// Code.
        code: String,
        /// Message.
        message: String,
    },
}

/// A message with what an agent or a reader needs to judge it.
#[derive(Clone, Debug)]
pub struct ReadMessage {
    /// The entry.
    pub id: EntryId,
    /// Author identity.
    pub author: IdentityId,
    /// Author's clock (ms).
    pub ts: u64,
    /// Text.
    pub text: String,
    /// The log it is in.
    pub log: LogId,
}

/// Something that happened in a [`MemberCore`], for an app's event stream
/// (spike 5). Off unless [`MemberCore::enable_events`] was called.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CoreEvent {
    /// Entries newly stored (from sync, or written here), in order.
    Stored(Vec<EntryId>),
    /// An outbox item was queued or changed state.
    Outbox(u64),
    /// The server confirmed an outbox item; it left the outbox.
    Delivered {
        /// The item.
        item: u64,
        /// The entry it became.
        entry: EntryId,
    },
    /// The connection state changed.
    Connection(AuthState),
    /// Who's online changed (spike 7).
    Presence,
    /// A file's upload or download moved, finished or failed, or the file
    /// was deleted (spike 9).
    File(pooch_wire::file::FileId),
    /// The server answered the request to turn off open invite links
    /// (spike 10): how many were open, or why it refused.
    LinksOff(Result<u32, String>),
    /// Deleting a banned person's messages moved on, finished or stopped
    /// (spike 10; see [`MemberCore::clean_ups`]).
    CleanUp(crate::cleanup::Progress),
    /// A device was added to your account here or removed from it (spike
    /// 16; see [`MemberCore::device_news`]).
    DeviceNews,
    /// A private message came ([`crate::mail`]), or one that you wrote on
    /// another device.
    Private {
        /// The conversation.
        talk: pooch_wire::Hash,
        /// The letter: a message, or something about one.
        id: crate::mail::letter::LetterId,
    },
    /// A private message of yours that waited under a number is signed: it
    /// has an ID from now on, and can't be thrown away any more.
    PrivateSigned {
        /// The number it had.
        item: u64,
        /// The conversation.
        talk: pooch_wire::Hash,
        /// Its ID.
        id: crate::mail::letter::LetterId,
    },
    /// The server has a private message of yours for the other person.
    PrivateSent(crate::mail::letter::LetterId),
    /// So many private messages waited too long for this device.
    PrivateMissed(u64),
    /// Something else about private messages is new: why one of yours waits,
    /// that one was given up, or how many can't be read. Look again at what
    /// is on the screen.
    PrivateChanged,
}

/// A signed-in member or agent.
#[derive(Debug)]
pub struct MemberCore {
    pub(crate) profile: Profile,
    pub(crate) node: SyncNode,
    local: PeerId,
    server: DialInfo,
    auth: AuthState,
    out: VecDeque<Out>,
    tick: u64,
    last_dial: Option<u64>,
    /// Which of the server's addresses are called next.
    calls: Calls,
    /// While a connection is up: the tick since which we wait for the
    /// server's answer.
    up: Option<u64>,
    /// The server sent its addresses on this connection, of use or not.
    heard: bool,
    /// We hung up at that tick, and haven't heard yet that it is done.
    hanging_up: Option<u64>,
    invite: Option<Result<String, CoreError>>,
    connect_count: u64,
    /// Presence messages the server hasn't answered yet
    /// ([`MemberCore::code_heard`]).
    unanswered: u32,
    /// The server said that there is no room for a thread or DM of ours
    /// ([`Control::Room`]).
    pub(crate) no_room: bool,
    pub(crate) clock: fn() -> u64,
    pub(crate) groups: Groups,
    group_due: bool,
    /// How many entries were stored when the group engine last looked.
    keys_seen: usize,
    pub(crate) outbox: Outbox,
    pub(crate) outbox_limit_ms: u64,
    pub(crate) events: Option<VecDeque<CoreEvent>>,
    last_auth: AuthState,
    /// Who the server says is online or idle (spike 7); empty offline.
    pub(crate) presence: BTreeMap<IdentityId, PresenceStatus>,
    /// How this device wants to appear right now.
    pub(crate) my_presence: PresenceStatus,
    /// Private nicknames (this device only).
    pub(crate) nicknames: crate::people::Nicknames,
    /// Whom you compared numbers with (this device only, spike 14).
    pub(crate) checks: crate::checks::Checks,
    /// What you were told about your devices (this device only, spike 16).
    pub(crate) news: crate::device_news::News,
    /// Files and their transfers (spike 9).
    pub(crate) files: MemberFiles,
    files_due: bool,
    /// Something went wrong handling a file message; reported by the next
    /// drain.
    files_error: Option<CoreError>,
    /// The community state at the membership heads it was folded at, so
    /// naming everyone on a page doesn't fold the log once per name.
    state_cache:
        std::sync::Mutex<Option<(Vec<EntryId>, std::sync::Arc<pooch_auth::CommunityState>)>>,
    /// See [`MemberCore::faces`].
    pub(crate) faces_cache: std::sync::Mutex<Option<FacesAt>>,
    /// Deleting banned people's messages (spike 10).
    pub(crate) cleanup: crate::cleanup::CleanUps,
    cleanup_due: bool,
    /// Coming back with this invite (spike 10).
    rejoin: Option<Invite>,
    rejoined: Option<Result<(), CoreError>>,
    links_off: Option<Result<u32, String>>,
    /// See [`MemberCore::appeal`].
    appealed: bool,
    /// What searching needs, in memory only (spike 11).
    pub(crate) search: crate::search::Index,
    /// What lists of threads need, in memory only (spike 12).
    pub(crate) folds: std::sync::Mutex<crate::threads::Folds>,
    /// A recovery code being replaced (spike 17).
    pub(crate) replacement: crate::recovery::Replacement,
    /// Private messages through the mailbox (experiment).
    pub(crate) private: crate::mail::Private,
    /// Something went wrong with them that nobody has heard of yet.
    private_error: Option<CoreError>,
}

/// What names looked like, and in which state of the community.
type FacesAt = (
    std::sync::Arc<pooch_auth::CommunityState>,
    std::sync::Arc<crate::faces::Faces>,
);

fn ended_state(e: Ended) -> AuthState {
    AuthState::Refused {
        code: e.code().into(),
        message: e.words().into(),
    }
}

impl MemberCore {
    /// A member over an open profile. `connected` is true when an
    /// [`Enroll`] just authenticated on the current connection.
    pub fn new(
        mut profile: Profile,
        store: CommunityStore,
        local: PeerId,
        server: DialInfo,
        statement_key: PublicKey,
        connected: bool,
    ) -> Result<MemberCore, CoreError> {
        let groups = Groups::load(&profile)?;
        let outbox = Outbox::open(profile.dir())?;
        // Spike 8: an owner or admin device sequences (signs heads
        // statements) while the server is out of reach; the node checks
        // the role itself.
        let identity = profile.config.identity_id()?;
        let mut cfg = NodeConfig::member(server.peer, statement_key)
            .with_max_frame(MAX_FRAME - 1)
            .with_signer(identity, profile.device.duplicate());
        cfg.stated = profile.stated(&store);
        if cfg.stated > 0 {
            profile.save_config()?;
        }
        let mut node = SyncNode::from_store(cfg, store);
        node.enable_journal();
        node.enable_statement_journal();
        let files = MemberFiles::open(
            &profile.dir().join(crate::files::DIR),
            node.store(),
            &outbox,
        )?;
        let nicknames = crate::people::Nicknames::open(profile.dir())?;
        let mut checks = crate::checks::Checks::open(profile.dir());
        if profile.config.ended.is_some() {
            // Left before this was forgotten (Pooch was closed in between).
            // If the file can't be removed now either, it counts for
            // nothing all the same, and the next start tries again.
            let _ = checks.clear();
        }
        let cleanup = crate::cleanup::CleanUps::open(profile.dir())?;
        let news = crate::device_news::News::open(profile.dir());
        // Removed or banned: say so at once, and don't dial.
        let auth = match profile.config.ended.as_deref().and_then(Ended::from_code) {
            Some(e) => ended_state(e),
            None => AuthState::Offline,
        };
        let my_presence = if profile.config.appear_offline {
            PresenceStatus::Hidden
        } else {
            PresenceStatus::Online
        };
        let mut m = MemberCore {
            replacement: crate::recovery::Replacement::open(profile.dir()),
            private: crate::mail::Private::open(profile.dir(), profile.config.identity_id()?),
            private_error: None,
            cleanup,
            cleanup_due: false,
            rejoin: None,
            rejoined: None,
            links_off: None,
            appealed: false,
            search: crate::search::Index::default(),
            folds: std::sync::Mutex::default(),
            state_cache: std::sync::Mutex::new(None),
            faces_cache: std::sync::Mutex::new(None),
            checks,
            news,
            presence: BTreeMap::new(),
            my_presence,
            nicknames,
            files,
            files_due: false,
            calls: Calls::new(&profile.config),
            up: None,
            heard: false,
            hanging_up: None,
            files_error: None,
            profile,
            node,
            local,
            server,
            auth,
            out: VecDeque::new(),
            tick: 0,
            last_dial: None,
            invite: None,
            connect_count: 0,
            unanswered: 0,
            no_room: false,
            clock: now_ms,
            groups,
            group_due: true,
            keys_seen: 0,
            outbox,
            outbox_limit_ms: crate::outbox::DEFAULT_LIMIT_MS,
            events: None,
            last_auth: AuthState::Offline,
        };
        // What came in an earlier run and wasn't told then.
        m.look_at_checks();
        m.look_at_devices(true);
        if connected {
            m.auth = AuthState::Ready;
            m.last_dial = Some(0);
            m.connect_count = 1;
            m.node.peer_up(m.server.peer);
            // The Enroll saw the Welcome, so announce presence here
            // (spike 7); the answer comes as a fresh presence list.
            m.send_presence();
            m.collect_private();
        }
        Ok(m)
    }

    /// The key of this device.
    pub fn device(&self) -> PublicKey {
        self.profile.device.public()
    }

    /// The group engine.
    pub fn groups(&self) -> &Groups {
        &self.groups
    }

    /// Whether we can post to `log` right now (our keys for its group are
    /// current), and in plain words why not.
    pub fn can_post(&self, log: &LogId) -> Result<(), CoreError> {
        self.groups
            .can_post(self.node.store(), log)
            .map_err(crate::group::not_ready)
    }

    /// Runs the group engine (after sync and on ticks).
    fn run_groups(&mut self) -> Result<(), CoreError> {
        let now = (self.clock)();
        let whole = self.caught_up();
        self.groups
            .step(&mut self.node, &mut self.profile, whole, now)?;
        self.keys_seen = self.node.store().len();
        Ok(())
    }

    /// Whether the group engine has looked at everything that is stored
    /// here. It runs once per tick, so keys that came with the last entries
    /// can take that long to be of use. Until then a message may count as
    /// one that this device has no key for.
    pub fn keys_looked_at(&self) -> bool {
        self.keys_seen == self.node.store().len()
    }

    /// Replaces the wall clock (ms), for deterministic simulations.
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

    /// Our identity.
    pub fn identity(&self) -> IdentityId {
        self.profile
            .config
            .identity_id()
            .unwrap_or(pooch_wire::Hash::ZERO)
    }

    /// Where we stand with the server.
    pub fn auth(&self) -> &AuthState {
        &self.auth
    }

    /// Set if the server said our time in this community ended (spike 10):
    /// removed, banned, or an agent whose owner was. Remembered across
    /// restarts, until the server lets us in again.
    pub fn ended(&self) -> Option<Ended> {
        Ended::from_code(self.profile.config.ended.as_deref()?)
    }

    /// Refuses anything that needs the community once our time in it ended.
    pub(crate) fn check_in(&self) -> Result<(), CoreError> {
        match self.ended() {
            Some(e) => Err(CoreError::Refused {
                code: e.code().into(),
                message: e.words().into(),
            }),
            None => Ok(()),
        }
    }

    /// Asks the server once more whether we may be in (someone may have
    /// undone the removal). One attempt: then it says so again.
    pub fn check_again(&mut self) {
        if matches!(self.auth, AuthState::Refused { .. }) {
            self.appealed = false;
            self.auth = AuthState::Offline;
            self.last_dial = None;
        }
    }

    /// Dials with the next tick instead of when it is due, if offline (and
    /// still in the community).
    pub(crate) fn dial_soon(&mut self) {
        if self.auth == AuthState::Offline && self.ended().is_none() {
            // (A call under way is given up for it, and nobody says so.)
            self.calls.over();
            self.last_dial = None;
        }
    }

    /// For a command that is over soon: every call goes to the earlier
    /// addresses too, because there may be no second one.
    pub(crate) fn call_everywhere(&mut self) {
        self.calls.everywhere();
    }

    /// Ends the connection, or the call for one. The next call waits until
    /// that is done, or the two could be mistaken for each other.
    fn hang_up(&mut self) {
        self.out.push_back(Out::Disconnect(self.server.peer));
        if self.up.take().is_some() {
            self.hanging_up = Some(self.tick);
        }
        self.calls.over();
    }

    /// A connection is up and the server's answer doesn't come: whoever
    /// passes our packets on may hold it back ([`Calls::patience`]). With a
    /// place on trial, the word on where the server is counts as the answer,
    /// because only that ends the trial.
    fn give_up_waiting(&mut self) {
        let waits = match self.auth {
            AuthState::Authenticating => true,
            AuthState::Ready => !self.heard && self.profile.config.on_trial.is_some(),
            _ => false,
        };
        if let Some(since) = self.up
            && waits
            && self.tick >= since + self.calls.patience()
        {
            self.calls.stalled();
            self.hang_up();
        }
    }

    /// Comes back to this community with a new invite after a removal
    /// (spike 10), as the same person: same keys, history and name, and an
    /// ordinary member. See [`MemberCore::rejoin_result`].
    pub fn rejoin(&mut self, link: &str) -> Result<(), CoreError> {
        let invite = Invite::from_link(link)?;
        invite.check_fresh(crate::entries::now_secs())?;
        if invite.community != self.node.store().community() {
            return Err(CoreError::Cannot(
                "That invite is for a different community.".into(),
                "Use it to join that community instead.",
            ));
        }
        if self.ended().is_none() {
            return Err(CoreError::Cannot(
                "You're already in this community.".into(),
                "Nothing to do.",
            ));
        }
        if matches!(self.ended(), Some(Ended::DeviceRemoved | Ended::Recovered)) {
            return Err(CoreError::Cannot(
                "This device isn't on your account any more, and an invite link can't bring it back.".into(),
                "To use Pooch on this computer again, link it as a new device in another data folder (--data-dir).",
            ));
        }
        if let Some(dial) = invite.iroh() {
            // The same server, perhaps at a new address.
            if pooch_crypto::to_hex(&dial.endpoint) == self.profile.config.server.endpoint {
                self.put_on_trial(Place::of(dial))?;
            }
        }
        self.hang_up();
        self.rejoin = Some(invite);
        self.rejoined = None;
        self.auth = AuthState::Offline;
        self.last_dial = None;
        Ok(())
    }

    /// Looks for the server at the addresses in an invite link to this
    /// community, for somebody who is in it: after the host's address has
    /// changed. Nothing else in the link counts: not its invite, and not
    /// whether that has expired. The known addresses stay, and the server
    /// has to be the one that is known ([`crate::places`]). Nothing counts
    /// while we are connected: the server says itself where it is.
    pub fn look_at(&mut self, link: &str) -> Result<(), CoreError> {
        let invite = Invite::from_link(link)?;
        if invite.community != self.node.store().community() {
            return Err(CoreError::Cannot(
                "That invite is for a different community.".into(),
                "Use it to join that community instead.",
            ));
        }
        let dial = invite
            .iroh()
            .ok_or(pooch_invite::InviteError::NoUsableTransport)?;
        if pooch_crypto::to_hex(&dial.endpoint) != self.profile.config.server.endpoint {
            return Err(CoreError::Cannot(
                "That link names this community, but leads to a server Pooch doesn't know. It wasn't used.".into(),
                "Ask the host for a new link, in a way that you know is really them.",
            ));
        }
        let on_trial = self.profile.config.on_trial.is_some();
        if self.auth == AuthState::Ready && (self.heard || !on_trial) {
            return Ok(());
        }
        if self.up.is_some() {
            // Somebody is there, and it isn't sure yet that it's the server.
            self.hang_up();
            self.auth = AuthState::Offline;
        }
        self.put_on_trial(Place::of(dial))
    }

    fn put_on_trial(&mut self, place: Place) -> Result<(), CoreError> {
        if self.profile.config.try_place(place) {
            self.profile.save_config()?;
        }
        self.dial_soon();
        Ok(())
    }

    /// The server's answer to [`MemberCore::rejoin`].
    pub fn rejoin_result(&self) -> Option<&Result<(), CoreError>> {
        self.rejoined.as_ref()
    }

    /// Gives up on a [`MemberCore::rejoin`] that got no answer.
    pub fn cancel_rejoin(&mut self) {
        if self.rejoin.take().is_some()
            && let Some(e) = self.ended()
        {
            self.auth = ended_state(e);
            self.hang_up();
        }
    }

    /// Told we're out, but we removed or banned someone ourselves that the
    /// server doesn't know of: tells it, once. True if there was something
    /// to tell. (See `control`: both sides of a quarrel.)
    fn appeal(&mut self) -> bool {
        if self.appealed || self.rejoin.is_some() {
            return false;
        }
        let key = self.profile.device.public();
        let view = self.store().membership();
        let mine: Vec<&pooch_wire::SignedEntry> = view
            .entries()
            .iter()
            .filter(|e| e.entry().device == key && !self.acked(&e.id()))
            .collect();
        let quarrel = mine.iter().any(|e| {
            matches!(
                e.entry().kind,
                pooch_wire::Kind::BAN | pooch_wire::Kind::MEMBER_REMOVE
            )
        });
        if !quarrel || mine.len() > MAX_APPEAL {
            return false;
        }
        let entries = mine.iter().map(|e| e.bytes().to_vec()).collect();
        self.appealed = true;
        self.auth = AuthState::Authenticating;
        self.up = Some(self.tick);
        self.node.peer_gone(self.server.peer);
        self.out.push_back(Out::Send {
            to: self.server.peer,
            bytes: Control::Appeal { entries }.to_frame(),
        });
        true
    }

    /// The server turned us away.
    fn turned_away(&mut self, code: String, message: String) {
        // The node must not go on talking to a server that stopped
        // listening.
        self.node.peer_gone(self.server.peer);
        // Hang up, so that a new invite can be tried right away.
        self.out.push_back(Out::Disconnect(self.server.peer));
        if !self.presence.is_empty() {
            self.presence.clear();
            self.emit(CoreEvent::Presence);
        }
        if let Some(e) = Ended::from_code(&code)
            && self.ended() != Some(e)
        {
            self.profile.config.ended = Some(code.clone());
            self.profile.config.turn_off_links = false;
            if matches!(e, Ended::DeviceRemoved | Ended::Recovered) {
                // This device has no say about the others any more, also
                // not if a recovery code makes it one again.
                self.profile.config.removing.clear();
            }
            self.save_or_report();
            // Whom you checked here goes with the community (spike 14).
            if let Err(e) = self.checks.clear() {
                self.files_error = Some(e);
            }
        }
        let coming_back = self.rejoin.take().is_some();
        self.auth = match self.ended() {
            Some(e) => ended_state(e),
            None => AuthState::Refused {
                code: code.clone(),
                message: message.clone(),
            },
        };
        if coming_back {
            self.rejoined = Some(Err(CoreError::Refused { code, message }));
        }
    }

    /// Saves the settings from inside [`Core::handle`]; a failure is
    /// reported by the next drain.
    fn save_or_report(&mut self) {
        if let Err(e) = self.profile.save_config() {
            self.files_error = Some(e);
        }
    }

    /// Asks the server to turn off every open invite link (mods and up;
    /// spike 10): now, or as soon as it can be reached, also after a
    /// restart. The answer comes as [`CoreEvent::LinksOff`].
    pub fn turn_off_links(&mut self) -> Result<(), CoreError> {
        self.check_in()?;
        let role = self.state().role(&self.identity());
        if role < Some(pooch_wire::body::Role::Mod) {
            return Err(CoreError::NotAllowed(
                "Only moderators, admins and the owner can turn off invite links.".into(),
            ));
        }
        self.links_off = None;
        self.profile.config.turn_off_links = true;
        self.profile.save_config()?;
        self.send_turn_off_links();
        Ok(())
    }

    /// The server's answer to the last [`MemberCore::turn_off_links`] in
    /// this session.
    pub fn links_off(&self) -> Option<&Result<u32, String>> {
        self.links_off.as_ref()
    }

    /// True while a request to turn off invite links hasn't been answered.
    pub fn links_off_waiting(&self) -> bool {
        self.profile.config.turn_off_links
    }

    fn send_turn_off_links(&mut self) {
        if self.profile.config.turn_off_links && self.auth == AuthState::Ready {
            self.out.push_back(Out::Send {
                to: self.server.peer,
                bytes: Control::RevokeInvites.to_frame(),
            });
        }
    }

    fn links_answered(&mut self, r: Result<u32, String>) {
        self.profile.config.turn_off_links = false;
        self.save_or_report();
        self.links_off = Some(r.clone());
        self.emit(CoreEvent::LinksOff(r));
    }

    /// Connections made so far.
    pub fn connect_count(&self) -> u64 {
        self.connect_count
    }

    /// How long the last successful connection to the server took to come
    /// up, if one was measured (spike 5).
    pub fn last_connect_ms(&self) -> Option<u64> {
        self.profile.config.last_connect_ms
    }

    /// Remembers how long this connection took to come up, so the next
    /// command knows how long a first attempt deserves.
    pub fn record_connect_ms(&mut self, ms: u64) -> Result<(), CoreError> {
        if self.profile.config.last_connect_ms == Some(ms) {
            return Ok(());
        }
        self.profile.config.last_connect_ms = Some(ms);
        self.profile.save_config()
    }

    /// True once the session with the server completed its hello both
    /// ways, nothing is left to fetch, and we have every head of the
    /// latest server statement: we hold everything the server announced.
    pub fn synced(&self) -> bool {
        if self.auth != AuthState::Ready || !self.node.is_ready(&self.server.peer) {
            return false;
        }
        let Some(latest) = self.node.statements().max_by_key(|s| s.seq) else {
            return false;
        };
        self.node.is_idle()
            && !self.is_removing()
            && self.replacement.entry.is_none()
            && latest
                .logs
                .iter()
                .all(|l| l.heads.iter().all(|h| self.node.store().contains(h)))
    }

    /// Signed in, and holding every head of the server's latest statement:
    /// nothing the server announced is missing here. Unlike
    /// [`MemberCore::synced`], entries of our own still on their way up
    /// don't count. The outbox sends only in this state, so it never seals
    /// without a membership change the server already announced.
    pub fn caught_up(&self) -> bool {
        self.auth == AuthState::Ready && self.node.caught_up_with(&self.server.peer)
    }

    /// True when the server's latest statement covers every head we hold:
    /// the server has everything this device has, including entries
    /// written outside the outbox (channel and membership changes). A
    /// short-lived command waits for this before it exits, because bytes
    /// handed to the transport aren't on the server yet.
    pub fn server_has_ours(&self) -> bool {
        let Some(latest) = self.node.statements().max_by_key(|s| s.seq) else {
            return false;
        };
        let store = self.node.store();
        self.node.all_heads().iter().all(|l| {
            let theirs = latest.heads_of(&l.log);
            l.heads
                .iter()
                .all(|h| theirs.iter().any(|t| t == h || store.is_ancestor(h, t)))
        })
    }

    /// True once a server statement covers `id` (the server has it).
    pub fn acked(&self, id: &EntryId) -> bool {
        let store = self.node.store();
        let Some(e) = store.get(id) else {
            return false;
        };
        let log = e.entry().log;
        self.node
            .statements()
            .any(|s| s.heads_of(&log).iter().any(|h| store.is_ancestor(id, h)))
    }

    /// Ticks since this program started.
    pub(crate) fn ticks(&self) -> u64 {
        self.tick
    }

    /// Asks the server for an invite link; see [`MemberCore::invite_result`].
    pub fn request_invite(&mut self, lifetime_secs: u64, max_uses: Option<u32>) {
        self.invite = None;
        self.out.push_back(Out::Send {
            to: self.server.peer,
            bytes: Control::CreateInvite {
                lifetime_secs,
                max_uses,
            }
            .to_frame(),
        });
    }

    /// The answer to [`MemberCore::request_invite`].
    pub fn invite_result(&self) -> Option<&Result<String, CoreError>> {
        self.invite.as_ref()
    }

    pub(crate) fn send_control(&mut self, c: &Control) {
        self.out.push_back(Out::Send {
            to: self.server.peer,
            bytes: c.to_frame(),
        });
    }

    /// Says how we appear. The server answers each of these with its file
    /// limit.
    pub(crate) fn send_presence(&mut self) {
        self.unanswered = self.unanswered.saturating_add(1);
        self.send_control(&Control::Presence {
            status: self.my_presence,
        });
    }

    pub(crate) fn limits_came(&mut self) {
        self.unanswered = self.unanswered.saturating_sub(1);
    }

    /// Whether the server has heard all that an owner's app said about
    /// their recovery code (spike 17). The server doesn't confirm that
    /// itself, but it answers in order, and a presence message follows. A
    /// short-lived command waits for this too before it exits.
    pub fn code_heard(&self) -> bool {
        !self.is_owner() || self.unanswered == 0
    }

    /// How many changes to the community this device has signed that the
    /// server's last statement doesn't have. Everything written after them
    /// builds on them, messages too, and waits with them.
    fn unconfirmed(&self, me: &IdentityId) -> usize {
        let store = self.node.store();
        let key = self.node.config().server_key;
        let kept = key.and_then(|k| store.latest_statement_of(&k));
        let latest = self.node.statements().chain(kept).max_by_key(|s| s.seq);
        let theirs = latest.map(|s| s.heads_of(&store.community()));
        let view = store.membership();
        let there = view.graph().closure_of_ids(theirs.unwrap_or_default());
        let device = self.profile.device.public();
        let mine = |e: &SignedEntry| e.entry().device == device && e.author_identity() == *me;
        let all = view.entries().iter().enumerate();
        all.filter(|(n, e)| mine(e) && !there.contains(*n)).count()
    }

    /// Fails unless this device may sign `changes` more changes to the
    /// community now. An action that takes several asks for all of them
    /// before it signs the first. (Once the server's chain is proven to have
    /// forked, no statement of it is taken, so none could ever confirm
    /// anything: there is no limit then.)
    pub(crate) fn room_for(&self, changes: usize) -> Result<(), CoreError> {
        let waiting = self.unconfirmed(&self.profile.config.identity_id()?);
        if waiting + changes <= MAX_UNCONFIRMED || self.node.server_lied() {
            return Ok(());
        }
        Err(CoreError::NotReady(format!(
            "The server hasn't confirmed your last {waiting} changes to this \
             community yet. Stay connected and try again once it has."
        )))
    }

    pub(crate) fn sign_and_add(
        &mut self,
        log: Option<LogId>,
        body: &Body,
    ) -> Result<EntryId, CoreError> {
        let ts = (self.clock)();
        if let Some(l) = log {
            if self.is_removing() {
                return Err(crate::group::not_ready(
                    pooch_group::Blocked::PendingRemoval,
                ));
            }
            // Content is sealed (spike 4).
            return self
                .groups
                .post(&mut self.node, &mut self.profile, l, body, ts);
        }
        if self.node.store().log_status() != LogStatus::Ok {
            return Err(crate::group::not_ready(pooch_group::Blocked::NeedsUpdate));
        }
        // It cites everything this device knows, and that has to fit.
        if self.node.store().too_scattered() {
            return Err(CoreError::NotReady(
                "Pooch is still catching up with this community. Stay connected a moment and try again."
                    .into(),
            ));
        }
        self.room_for(1)?;
        // What the server's door asks about the server itself: like the
        // rules below, it must hold before anything is stored.
        self.check_about_server(body)?;
        let identity = self.profile.config.identity_id()?;
        let seq = next_seq(
            self.node.store(),
            &self.profile.device.public(),
            self.profile.config.next_seq,
        );
        let e = membership_entry(
            self.node.store(),
            &self.profile.device,
            identity,
            seq,
            body,
            ts,
        );
        // The question that the server asks. An entry that it refuses must
        // never be stored here: everything this device signs from then on
        // would build on it and be refused too.
        let view = self.node.store().membership();
        if !view.counted_when_signed(&e) {
            let why = match view.check_new(&identity, &e.entry().device, body) {
                Err(r) => format!("{:?}", Invalid::Membership(r)),
                Ok(()) => "it wouldn't count".into(),
            };
            return Err(CoreError::NotAllowed(format!(
                "The community's rules don't allow that ({why})."
            )));
        }
        // Durable device state first: never reuse a seq.
        self.profile.config.next_seq = seq + 1;
        self.profile.save_config()?;
        let r = self
            .node
            .add_local(e.bytes())
            .map_err(|err| CoreError::Rejected(format!("{err:?}")))?;
        match r.status {
            s if s.is_accepted() => Ok(e.id()),
            EntryStatus::Invalid(why) => Err(CoreError::NotAllowed(format!(
                "The community's rules don't allow that ({why:?})."
            ))),
            other => Err(CoreError::Rejected(format!("{other:?}"))),
        }
    }

    /// Finds a channel by name (with or without `#`) or ID prefix.
    pub fn channel(&self, name: &str) -> Result<LogId, CoreError> {
        let name = name.trim_start_matches('#');
        let state = self.node.store().membership().state();
        state
            .channels
            .iter()
            .find(|(id, info)| {
                info.name == name || (name.len() >= 6 && id.to_hex().starts_with(name))
            })
            .map(|(id, _)| *id)
            .ok_or_else(|| CoreError::NotFound(format!("There's no channel called #{name}.")))
    }

    /// Posts a message in a channel or thread log.
    pub fn say(&mut self, log: LogId, text: &str) -> Result<EntryId, CoreError> {
        self.sign_and_add(
            Some(log),
            &Body::Message(Message {
                text: text.into(),
                ..Message::default()
            }),
        )
    }

    /// Opens a task right away, without the outbox: a message in `channel`,
    /// a thread on it, and status "open". Returns the thread's log ID.
    /// Apps use [`MemberCore::queue_task`], which also works offline.
    pub fn open_task(&mut self, channel: LogId, title: &str) -> Result<LogId, CoreError> {
        let root = self.say(channel, &format!("Task: {title}"))?;
        let thread = self.sign_and_add(
            Some(channel),
            &Body::ThreadOpen(ThreadOpen {
                root,
                title: title.into(),
            }),
        )?;
        self.set_task(thread, Some(TaskStatus::Open), None)?;
        Ok(thread)
    }

    /// Changes a task's status and/or assignee.
    pub fn set_task(
        &mut self,
        thread: LogId,
        status: Option<TaskStatus>,
        assignee: Option<Option<IdentityId>>,
    ) -> Result<EntryId, CoreError> {
        self.sign_and_add(
            Some(thread),
            &Body::TaskSet(TaskSet {
                status,
                assignee,
                due: None,
            }),
        )
    }

    /// Certifies one of our agents (we must be its declared owner).
    /// Requests every channel, posting, no history, 10 posts a minute; only
    /// the owner may ask or command it.
    pub fn certify_agent(&mut self, agent: IdentityId, name: &str) -> Result<EntryId, CoreError> {
        self.certify_agent_with(agent, name, Scope::default(), Scope::default())
    }

    /// Certifies one of our agents with ask and command scopes for other
    /// members.
    pub fn certify_agent_with(
        &mut self,
        agent: IdentityId,
        name: &str,
        ask: Scope,
        command: Scope,
    ) -> Result<EntryId, CoreError> {
        self.sign_and_add(
            None,
            &Body::AgentCert(AgentCert {
                agent,
                provider: format!("local:{name}"),
                memory: false,
                requested: AgentCaps {
                    channels: ChannelScope::All,
                    can_post: true,
                    can_read_history: false,
                    can_dm: false,
                    can_read_attachments: false,
                    rate_limit_per_min: 10,
                },
                ask,
                command,
                expires_at: None,
            }),
        )
    }

    /// Limits an agent (admins only): the agent's effective permissions
    /// are this cap intersected with its owner's cert.
    pub fn cap_agent(&mut self, agent: IdentityId, caps: AgentCaps) -> Result<EntryId, CoreError> {
        self.sign_and_add(None, &Body::AgentCap(AgentCap { agent, caps }))
    }

    /// Adds a device to our identity.
    pub fn add_device(&mut self, device: PublicKey) -> Result<EntryId, CoreError> {
        self.sign_and_add(None, &Body::DeviceAdd(DeviceChange { device }))
    }

    /// A channel or thread, folded for display, with every body this
    /// device can open (the rest are counted in `hidden`).
    pub fn view(&self, log: &LogId) -> Option<ChannelView> {
        self.groups.view(self.node.store(), log)
    }

    /// The community state now (every accepted membership entry applied),
    /// cached until the membership log changes.
    pub fn state(&self) -> std::sync::Arc<pooch_auth::CommunityState> {
        let view = self.node.store().membership();
        let heads = view.heads();
        let mut cache = self
            .state_cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((h, s)) = cache.as_ref()
            && *h == heads
        {
            return s.clone();
        }
        let s = std::sync::Arc::new(view.state());
        *cache = Some((heads, s.clone()));
        s
    }

    /// A display name for an identity: "you", your private nickname for
    /// them, the name they chose, or their handle.
    pub fn who(&self, id: &IdentityId) -> String {
        if *id == self.identity() {
            return "you".into();
        }
        if let Some(n) = self.nicknames.get(id) {
            return n.to_string();
        }
        self.label(id)
    }

    /// The name everyone sees for an identity (never "you", never a
    /// nickname): the name they chose (spike 7), else their handle. Agents
    /// always show their handle: `agent-645e26 (helper)`. When another
    /// member's name looks the same, the long form of the ID is in it
    /// ([`MemberCore::long_id`]).
    ///
    /// Agents read this too: it must not say whom you checked.
    pub fn label(&self, id: &IdentityId) -> String {
        let state = self.state();
        let twin = self.faces().has_twin(id);
        match crate::people::chosen_name(&state, id) {
            Some(name) if twin => format!("{name} ({})", self.long_id(id)),
            Some(name) => name,
            None if twin => {
                let key = self.key_name(id);
                let rest = key.split_once(' ').map_or("", |(_, r)| r);
                format!("{} {rest}", self.long_id(id)).trim_end().into()
            }
            None => self.key_name(id),
        }
    }

    /// The name derived from an identity's key, never chosen:
    /// `owner-3fa2c1`, `member-…`, `agent-… (name)` or `server`.
    pub fn key_name(&self, id: &IdentityId) -> String {
        let view = self.node.store().membership();
        if *id == view.owner() {
            return format!("owner-{}", &id.to_hex()[..6]);
        }
        if view.state().servers.contains(id) {
            return "server".into();
        }
        let agent = view.identities().agent_of(view.graph(), id).is_some();
        // The owner-signed cert carries the name `agent add` gave
        // (`local:NAME`); the ID stays in front so a name can't pose as
        // someone else.
        if let Some(name) = view
            .state()
            .agents
            .get(id)
            .and_then(|a| a.cert.provider.strip_prefix("local:"))
            .filter(|n| {
                !n.is_empty() && n.chars().all(|c| c.is_alphanumeric() || "-_ ".contains(c))
            })
        {
            return format!("agent-{} ({name})", &id.to_hex()[..6]);
        }
        format!(
            "{}-{}",
            if agent { "agent" } else { "member" },
            &id.to_hex()[..6]
        )
    }

    pub(crate) fn persist(&mut self) -> Result<(), CoreError> {
        let new = self.node.take_inserted();
        // The entries before the statements that name them, now or later.
        if !new.is_empty()
            && let Err(e) = self.profile.persist(&new)
        {
            self.node.put_back_inserted(new);
            return Err(e);
        }
        let changes = self.node.take_statement_changes();
        self.profile.persist_statements(changes)?;
        self.profile.note_stated(&self.node)?;
        if !new.is_empty() {
            let entries: Vec<pooch_wire::SignedEntry> = new
                .iter()
                .filter_map(|b| pooch_wire::SignedEntry::decode(b).ok())
                .collect();
            self.emit(CoreEvent::Stored(entries.iter().map(|e| e.id()).collect()));
            self.files_entries_stored(&entries);
            let community = self.node.store().community();
            self.news.due |= entries.iter().any(|e| e.entry().log == community);
            if self.news.due {
                self.look_at_checks();
            }
            self.look_at_devices(false);
        }
        Ok(())
    }

    /// Turns on the event stream (see [`MemberCore::next_event`]).
    pub fn enable_events(&mut self) {
        self.events.get_or_insert_with(VecDeque::new);
    }

    /// The next event, if events are on.
    pub fn next_event(&mut self) -> Option<CoreEvent> {
        self.events.as_mut()?.pop_front()
    }

    pub(crate) fn emit(&mut self, e: CoreEvent) {
        if let Some(ev) = &mut self.events {
            ev.push_back(e);
        }
    }

    /// The server's peer ID.
    pub fn server_peer(&self) -> PeerId {
        self.server.peer
    }

    /// Queues something to send with the next [`Core::drain`].
    pub(crate) fn queue_out(&mut self, o: Out) {
        self.out.push_back(o);
    }

    /// An entry's body, opened if it is sealed and this device holds the
    /// key. `None` if unknown or unreadable here.
    pub fn open_entry(&self, id: &EntryId) -> Option<Body> {
        let e = self.store().get(id)?;
        let f = e.entry();
        if f.alg.aead == pooch_crypto::AeadAlg::None {
            Body::decode(f.kind, &f.body).ok()
        } else {
            self.groups.open(self.store(), e)
        }
    }

    /// The group engine, for tests that simulate crashes.
    #[doc(hidden)]
    pub fn groups_mut(&mut self) -> &mut Groups {
        &mut self.groups
    }
}

impl Core for MemberCore {
    fn handle(&mut self, ev: TransportEvent) {
        match ev {
            TransportEvent::PeerUp { peer, .. } if peer == self.server.peer => {
                self.up = Some(self.tick);
                self.heard = false;
                if self.auth != AuthState::Ready {
                    self.auth = AuthState::Authenticating;
                }
            }
            TransportEvent::Frame { from, frame } if from == self.server.peer => {
                let b = frame.as_bytes();
                match b.first() {
                    Some(&CH_SYNC) if self.auth == AuthState::Ready => {
                        self.node.handle_frame(from, &b[1..]);
                    }
                    Some(&CH_FILE) if self.auth == AuthState::Ready => {
                        if let Ok(m) = FileMsg::decode(&b[1..])
                            && let Err(e) = self.on_file_msg(m, self.tick)
                        {
                            self.files_error = Some(e);
                        }
                    }
                    Some(&CH_MAIL)
                        if self.auth == AuthState::Ready && crate::mail::switch::is_on() =>
                    {
                        if let Ok(m) = MailMsg::decode(&b[1..]) {
                            self.private.hear(m);
                        }
                    }
                    Some(&CH_CONTROL) => match Control::decode(&b[1..]) {
                        Ok(Control::Level { .. }) => self.out.push_back(Out::Send {
                            to: self.server.peer,
                            bytes: Control::Level { level: LEVEL }.to_frame(),
                        }),
                        Ok(Control::Challenge {
                            nonce, community, ..
                        }) => {
                            if community != self.node.store().community() {
                                self.auth = AuthState::Refused {
                                    code: "host.wrong_community".into(),
                                    message: "That server hosts a different community.".into(),
                                };
                                return;
                            }
                            let identity = self.identity();
                            let t = device_auth_transcript(
                                &community,
                                &self.server.peer.0,
                                &self.local.0,
                                &nonce,
                                &identity,
                            );
                            self.auth = AuthState::Authenticating;
                            let device = self.profile.device.public();
                            let sig = self.profile.device.sign(&t);
                            let genesis = self.node.store().get(&identity).map(|g| g.bytes());
                            let hello = match (&self.rejoin, genesis) {
                                (Some(invite), Some(genesis)) => {
                                    let proof = join_proof(
                                        &invite.secret,
                                        &JoinTranscript {
                                            community,
                                            host_peer: self.server.peer.0,
                                            joiner_peer: self.local.0,
                                            challenge: nonce,
                                            identity_genesis: genesis,
                                            key_package: &[],
                                        },
                                    );
                                    Control::Rejoin {
                                        invite_id: invite.secret.id(),
                                        proof,
                                        identity,
                                        device,
                                        sig,
                                    }
                                }
                                _ => Control::DeviceAuth {
                                    identity,
                                    device,
                                    sig,
                                },
                            };
                            self.out.push_back(Out::Send {
                                to: self.server.peer,
                                bytes: hello.to_frame(),
                            });
                        }
                        Ok(Control::Welcome { .. }) => {
                            self.auth = AuthState::Ready;
                            self.appealed = false;
                            if self.profile.config.ended.take().is_some() {
                                self.save_or_report();
                            }
                            if self.rejoin.take().is_some() {
                                self.rejoined = Some(Ok(()));
                            }
                            self.connect_count += 1;
                            // (If there still is none, it says so next.)
                            self.no_room = false;
                            self.node.peer_up(self.server.peer);
                            self.files.reconnected();
                            // Spike 7: say how we appear (the server keeps
                            // nothing across a reconnect).
                            // (After the word about the code, so that the
                            // answer covers it.)
                            self.unanswered = 0;
                            self.tell_code_saved();
                            self.send_presence();
                            self.collect_private();
                            self.send_turn_off_links();
                        }
                        Ok(Control::PresenceList { entries }) => {
                            let new: BTreeMap<IdentityId, PresenceStatus> =
                                entries.into_iter().collect();
                            if new != self.presence {
                                self.presence = new;
                                self.emit(CoreEvent::Presence);
                            }
                        }
                        Ok(Control::Refused { code, message }) => {
                            let ended = Ended::from_code(&code);
                            if ended.is_some_and(Ended::may_appeal) && self.appeal() {
                                // The server decides again.
                            } else if self.auth != AuthState::Ready || ended.is_some() {
                                self.turned_away(code, message);
                            } else if code == LINKS_NOT_ALLOWED || code == LINKS_FAILED {
                                self.links_answered(Err(message));
                            } else {
                                // A refusal of a request (an invite), not of us.
                                self.invite = Some(Err(CoreError::Refused { code, message }));
                            }
                        }
                        Ok(Control::Room { left }) => {
                            self.no_room = !left;
                            self.node.holds_back(&self.server.peer, !left);
                        }
                        Ok(Control::Addresses { relays, direct })
                            if self.auth == AuthState::Ready =>
                        {
                            self.heard = true;
                            let place = Place::named(&relays, &direct);
                            if let Some(news) = self.profile.config.server_is_at(place) {
                                self.calls.told();
                                if news {
                                    self.save_or_report();
                                }
                            }
                        }
                        Ok(Control::InvitesRevoked { count }) => self.links_answered(Ok(count)),
                        Ok(Control::InviteCreated { link }) => self.invite = Some(Ok(link)),
                        _ => {}
                    },
                    _ => {}
                }
            }
            TransportEvent::PeerGone { peer, reason } if peer == self.server.peer => {
                self.calls.gone();
                (self.up, self.hanging_up) = (None, None);
                if !matches!(self.auth, AuthState::Refused { .. }) {
                    self.auth = AuthState::Offline;
                }
                self.private.disconnected();
                // Offline, we can't know who's online.
                if !self.presence.is_empty() {
                    self.presence.clear();
                    self.emit(CoreEvent::Presence);
                }
                self.node
                    .handle_event(TransportEvent::PeerGone { peer, reason });
            }
            _ => {}
        }
    }

    fn on_tick(&mut self) {
        self.tick += 1;
        self.node.tick(self.tick);
        self.group_due = true;
        self.files_due = true;
        self.cleanup_due = true;
        if let Err(e) = self.run_removals(self.tick) {
            self.files_error = Some(e);
        }
        if let Err(e) = self.run_replacement(self.tick) {
            self.files_error = Some(e);
        }
        self.give_up_waiting();
        // (It is done at once. This is for the case that nobody says so.)
        if let Some(since) = self.hanging_up {
            if self.tick < since + HANG_UP {
                return;
            }
            let (peer, reason) = (self.server.peer, GoneReason::Closed);
            self.handle(TransportEvent::PeerGone { peer, reason });
        }
        // Out of the community: one attempt when asked, never a loop.
        if self.auth == AuthState::Offline
            && self.rejoin.is_none()
            && let Some(e) = self.ended()
            && let Some(dialed) = self.last_dial
        {
            if self.tick >= dialed + ONE_TRY {
                self.auth = ended_state(e);
            }
            return;
        }
        let due = self
            .last_dial
            .is_none_or(|t| self.tick >= t + RECONNECT_EVERY);
        if self.auth == AuthState::Offline && due {
            self.last_dial = Some(self.tick);
            // (Out of the community and only asking: one call.)
            let asks_once = self.ended().is_some() && self.rejoin.is_none();
            let turn = self.calls.next(&self.profile.config, self.tick, asks_once);
            if matches!(turn, Turn::Trial(_)) && !self.profile.config.trial_called {
                self.profile.config.trial_called = true;
                self.save_or_report();
            }
            let to = self.profile.config.dial(turn);
            self.out
                .push_back(Out::Connect(to.unwrap_or_else(|_| self.server.clone())));
        }
    }

    fn room(&mut self, of: &dyn Fn(&PeerId) -> usize) {
        let server = self.server.peer;
        // The other half is for everything that can't wait.
        self.node.room(&server, of(&server) / 2);
    }

    fn drain(&mut self) -> Result<Vec<Out>, CoreError> {
        if std::mem::take(&mut self.group_due) {
            self.run_groups()?;
        }
        if !self.outbox.is_empty() {
            self.run_outbox()?;
        }
        if self.profile.config.pending_name.is_some() {
            self.run_pending_name()?;
        }
        if std::mem::take(&mut self.cleanup_due) {
            self.run_clean_up()?;
        }
        self.persist()?;
        // Nobody has to wait with chat because those can't be saved.
        match self.run_private() {
            Err(e @ (CoreError::Store(_) | CoreError::Private(_))) => {
                self.private_error = Some(e);
            }
            done => done?,
        }
        if self.auth != self.last_auth {
            self.last_auth = self.auth.clone();
            self.emit(CoreEvent::Connection(self.auth.clone()));
        }
        let mut outs: Vec<Out> = self.out.drain(..).collect();
        outs.extend(self.node.take_unsent().into_iter().map(Out::unsent));
        while let Some(o) = self.node.poll_output() {
            match o {
                pooch_sync::Output::Send { to, frame } => {
                    let mut bytes = Vec::with_capacity(frame.len() + 1);
                    bytes.push(CH_SYNC);
                    bytes.extend_from_slice(frame.as_bytes());
                    outs.push(Out::Send { to, bytes });
                }
                pooch_sync::Output::Disconnect { peer, .. } => outs.push(Out::Disconnect(peer)),
            }
        }
        // Files last, so chat goes first within a round.
        if let Some(e) = self.files_error.take() {
            return Err(e);
        }
        if std::mem::take(&mut self.files_due) {
            self.run_files(self.tick)?;
            outs.extend(self.out.drain(..));
        }
        // Whatever is to be sent goes out first.
        match self.private_error.take_if(|_| outs.is_empty()) {
            Some(e) => Err(e),
            None => Ok(outs),
        }
    }
}
