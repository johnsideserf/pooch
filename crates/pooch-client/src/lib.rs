//! # pooch-client
//!
//! The API an app uses (spike 5): the desktop app in spike 6, and the
//! CLI's `say`, `read`, `channel`, `dm` and `outbox` commands today.
//!
//! - **Small and async.** [`Client`] manages profiles on this computer:
//!   list communities, create one, join one, open one, host one.
//!   [`Community`] is an open community: members, channels and DMs with
//!   display names and roles; messages page by page, decrypted, with
//!   edits, reactions, replies and threads resolved; send, edit, react,
//!   reply and task changes, all through the outbox; channels and DMs;
//!   invites; doctor.
//! - **Files** (spike 9): [`Community::check_file`] when one is attached,
//!   [`Community::post_files`] to send, [`Community::picture`] to show one
//!   (checked first) and [`Community::save_file`] to keep one.
//! - **Moderation** (spike 10): [`Community::remove_member`],
//!   [`Community::ban_member`], [`Community::unban_member`],
//!   [`Community::set_role`], [`Community::moderation_log`]; each person
//!   comes with what you may do about them ([`MemberInfo::can`]).
//! - **Search** (spike 11): [`Community::search`], on this device alone.
//! - **An event stream.** [`Community::subscribe`] yields [`Event`]s: new
//!   message, edit, reaction, task, member change, channel change, outbox
//!   status, connection status, doctor warning.
//! - **Plain data.** Every type in [`types`] is serde-serialisable, IDs as
//!   hex strings, errors as [`ClientError`] (code, plain message, one
//!   action). No UI code.
//!
//! ## Why a separate crate
//!
//! `pooch-core` is sans-IO protocol logic plus the Tokio driver for the
//! CLI's one-shot commands; its types are wire types without serde, and
//! it has no notion of a long-lived app session. The facade needs
//! different things: a background task that owns the session, a command
//! channel, a broadcast event stream, and stable serialisable types an
//! app (and a Tauri bridge) can depend on without seeing protocol types.
//! Keeping that in its own crate keeps `pooch-core`'s API about the
//! protocol, and lets the app's API change shape without touching it.
//!
//! ## How it runs
//!
//! [`Community`] owns a background Tokio task that owns the
//! [`pooch_core::net::Session`]. Every method sends a closure to that task
//! and awaits the answer, so calls are serialised with network handling
//! and never block on the network themselves: posting while offline just
//! queues. The connection comes up and comes back by itself.

pub mod types;

mod code_info;
mod convert;
mod devices;
mod files;
mod for_you;
mod moderation;
mod people_lines;
mod private;
pub mod recovery;
mod search;
mod signal;
mod threads;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use pooch_auth::CommunityState;
use pooch_core::CoreError;
use pooch_core::faces::Told;
use pooch_core::member::{AuthState, CoreEvent};
use pooch_core::net::{HostStart, JoinAs, RunningHost, Session, join, start_host};
use pooch_core::outbox::OutboxState;
use pooch_core::profile::{ProfileConfig, Settings};
use pooch_core::send::{Draft, Target};
use pooch_core::setup::{HostSetup, create_community};
use pooch_files::stage::Prepared;
use pooch_log::EntryStatus;
use pooch_store::paths::{self, DataDirSource};
use pooch_wire::body::Body;
use pooch_wire::file::FileId;
use pooch_wire::{EntryId, IdentityId, LogId};
use tokio::sync::{broadcast, mpsc, oneshot};

use crate::code_info::CodeWatch;
pub use crate::code_info::{
    CodeInfo, CodeStanding, MyChange, OutgoingDevice, OwnChange, RecoverOutlook, Replacing, Typed,
    UndoState,
};
pub use crate::convert::plain_words;
use crate::convert::*;
pub use crate::devices::{NEWS_SHOWN, news as device_news_of};
pub use crate::private::private_messages;
use crate::signal::Signal;
pub use crate::types::*;
pub use pooch_core::VERSION;

/// How long [`Client::join`] keeps trying to reach the community. Enough
/// for a few dials of 10 s, and to read and answer the question a Mac asks
/// about the local network.
pub const JOIN_WAIT: Duration = Duration::from_secs(45);
/// How long the community's server gets to make an invite link.
const INVITE_WAIT: Duration = Duration::from_secs(30);
/// Offline (not by choice) this long before a doctor warning.
pub const OFFLINE_WARNING_AFTER: Duration = Duration::from_secs(60);
/// The shortest first connection attempt ([`Community::first_try`]).
pub const FIRST_TRY_MIN: Duration = Duration::from_millis(2000);
/// The longest first connection attempt.
pub const FIRST_TRY_MAX: Duration = Duration::from_secs(10);

/// How long a first connection attempt gets before an app or command
/// works from saved data: twice the last measured connect time, between
/// [`FIRST_TRY_MIN`] and [`FIRST_TRY_MAX`]. A host on the same network
/// answers in well under a second; one reached through a slow relay keeps
/// the longer try it needs.
pub fn first_try_for(last_connect_ms: Option<u64>) -> Duration {
    let measured = Duration::from_millis(last_connect_ms.unwrap_or(0).saturating_mul(2));
    measured.clamp(FIRST_TRY_MIN, FIRST_TRY_MAX)
}
/// Events buffered per subscriber before the oldest are dropped.
pub const EVENT_BUFFER: usize = 4096;

/// Profiles on this computer.
#[derive(Clone, Debug)]
pub struct Client {
    data: PathBuf,
    source: DataDirSource,
    /// One clone per community it opened whose connection isn't closed yet.
    running: Arc<()>,
}

/// Between looks for joins that are over ([`forget_old_joins`]).
const TIDY_EVERY: Duration = Duration::from_secs(60 * 60);
/// Between looks for keys that a channel still waits for.
const KEYS_LOOK_AGAIN: Duration = Duration::from_millis(200);
/// How long after keys came in they are watched for what they open.
const KEYS_SETTLE: Duration = Duration::from_secs(5);

/// Erases what is left of joins that are over, a recovery code among it:
/// at every start, and every [`TIDY_EVERY`] while a community is open.
fn forget_old_joins(data: &Path) {
    pooch_core::joining::forget_old(data, pooch_core::entries::now_secs());
}

fn read_config(dir: &Path) -> Option<ProfileConfig> {
    let b = pooch_store::files::read_optional(&dir.join("profile.json")).ok()??;
    serde_json::from_slice(&b).ok()
}

/// A new community's answers.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct NewCommunity {
    /// Its name.
    pub name: String,
    /// New members can read history from before they joined.
    pub history_for_new_members: bool,
    /// Days to keep messages; `None` keeps them.
    pub retention_days: Option<u32>,
    /// Only this computer can connect (testing).
    pub local_only: bool,
    /// Your display name in it (everyone in the community sees it);
    /// `None` keeps the name derived from your key.
    #[serde(default)]
    pub your_name: Option<String>,
}

impl Client {
    /// Uses `data_dir`, or `POOCH_DATA_DIR`, or the system's app-data
    /// folder.
    pub fn open(data_dir: Option<&Path>) -> Result<Client, ClientError> {
        let (data, source) =
            paths::resolve_data_dir(data_dir).map_err(|e| ClientError::from(CoreError::from(e)))?;
        forget_old_joins(&data);
        Ok(Client {
            data,
            source,
            running: Arc::new(()),
        })
    }

    /// Waits up to `limit` until every community opened with this client
    /// and dropped since has closed its connection. A process that ends
    /// before that leaves the server talking to a device that's gone, and
    /// the next try to connect may fail for a moment.
    pub async fn wait_closed(self, limit: Duration) -> bool {
        let running = Arc::downgrade(&self.running);
        drop(self);
        let until = Instant::now() + limit;
        while running.strong_count() > 0 {
            if Instant::now() >= until {
                return false;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        true
    }

    /// The data folder.
    pub fn data_dir(&self) -> &Path {
        &self.data
    }

    /// Communities this computer has a profile in.
    pub fn communities(&self) -> Result<Vec<CommunityInfo>, ClientError> {
        let mut out = Vec::new();
        for hex in paths::list_communities(&self.data).map_err(CoreError::from)? {
            let me = read_config(&paths::me_dir(&self.data, &hex));
            let host = read_config(&paths::host_dir(&self.data, &hex));
            let Some(cfg) = me.as_ref().or(host.as_ref()) else {
                continue;
            };
            out.push(CommunityInfo {
                id: hex.clone(),
                name: cfg.community_name.clone(),
                hosted_here: host.is_some(),
                member_here: me.is_some(),
            });
        }
        Ok(out)
    }

    fn find(&self, which: Option<&str>) -> Result<CommunityInfo, ClientError> {
        let hex = pooch_core::setup::pick_community(&self.data, which)?;
        self.communities()?
            .into_iter()
            .find(|c| c.id == hex)
            .ok_or_else(|| ClientError::from(CoreError::NoProfile(self.data.clone())))
    }

    /// Creates a community hosted on this computer, with your member
    /// profile in it. Start serving it with [`Client::start_host`].
    pub fn create_community(&self, new: &NewCommunity) -> Result<CommunityInfo, ClientError> {
        let settings = Settings {
            history: if new.history_for_new_members {
                "everything".into()
            } else {
                "from_join".into()
            },
            retention_days: new.retention_days,
            mode: "direct".into(),
        };
        let bind_ip = if new.local_only {
            std::net::Ipv4Addr::LOCALHOST.into()
        } else {
            std::net::Ipv4Addr::UNSPECIFIED.into()
        };
        let created = create_community(
            &self.data,
            &HostSetup {
                name: new.name.clone(),
                settings,
                bind_ip,
                relay_port: 0,
                quic_port: 0,
                port_mapping: !new.local_only,
                backup_relay: None,
                device_name: "this computer".into(),
                owner_name: new
                    .your_name
                    .as_deref()
                    .map(str::trim)
                    .filter(|n| !n.is_empty())
                    .map(str::to_string),
            },
        )?;
        Ok(CommunityInfo {
            id: created.community.to_hex(),
            name: new.name.clone(),
            hosted_here: true,
            member_here: true,
        })
    }

    /// Starts serving a community hosted here (in the background).
    pub async fn start_host(&self, which: Option<&str>) -> Result<Host, ClientError> {
        let c = self.find(which)?;
        let dir = paths::host_dir(&self.data, &c.id);
        let mut running = start_host(
            &dir,
            HostStart {
                port_mapping: None,
                tunnel_requested: false,
                mapping_wait: None,
            },
        )
        .await?;
        // Nothing reads the host's console events in an app, so drain
        // them: a host left running for days mustn't pile them up.
        let (_, empty) = mpsc::unbounded_channel();
        let mut console = std::mem::replace(&mut running.events, empty);
        tokio::spawn(async move { while console.recv().await.is_some() {} });
        Ok(Host { running })
    }

    /// Joins from an invite link (as a person, on this device), and sets
    /// your display name there if you give one. A name the rules refuse
    /// fails before joining.
    pub async fn join(
        &self,
        link: &str,
        device_name: &str,
        your_name: Option<&str>,
    ) -> Result<Community, ClientError> {
        let your_name = match your_name.map(str::trim).filter(|n| !n.is_empty()) {
            Some(n) => Some(pooch_core::people::check_display_name(n)?),
            None => None,
        };
        let mut s = join(
            &self.data,
            link,
            JoinAs::Person {
                device_name: device_name.into(),
            },
            JOIN_WAIT,
        )
        .await?;
        if let Some(n) = your_name {
            s.core.set_name_soon(&n)?;
        }
        let info = CommunityInfo {
            id: s.core.store().community().to_hex(),
            name: s.core.profile().config.community_name.clone(),
            hosted_here: false,
            member_here: true,
        };
        Ok(Community::spawn(s, info, self.clone()))
    }

    /// The ID of the community an invite link is for. If that one is open
    /// already and its [`ConnectionStatus`] is `Ended`, use
    /// [`Community::rejoin`] instead of [`Client::join`].
    pub fn community_of_link(link: &str) -> Result<String, ClientError> {
        Ok(pooch_core::net::community_of_link(link)?.to_hex())
    }

    /// Opens a community (by name or ID start; `None` if there's only
    /// one). Returns at once: what's saved is readable straight away,
    /// and the connection comes up in the background.
    pub async fn open_community(&self, which: Option<&str>) -> Result<Community, ClientError> {
        self.open_how(which, false).await
    }

    /// Opens a community without connecting, to work with what is on this
    /// device: nobody is contacted (spike 11).
    pub async fn open_offline(&self, which: Option<&str>) -> Result<Community, ClientError> {
        self.open_how(which, true).await
    }

    async fn open_how(&self, which: Option<&str>, offline: bool) -> Result<Community, ClientError> {
        let info = self.find(which)?;
        let dir = paths::me_dir(&self.data, &info.id);
        if !dir.join("profile.json").exists() {
            return Err(CoreError::NoProfile(dir).into());
        }
        let s = if offline {
            Session::start_offline(&dir).await?
        } else {
            Session::start(&dir).await?
        };
        let repaired = s.core.profile().repair.is_some();
        let c = Community::spawn(s, info, self.clone());
        if repaired {
            let _ = c.events.send(Event::DoctorWarning {
                finding: DoctorFinding {
                    code: "log.repaired".into(),
                    level: Level::Note,
                    message: "Pooch stopped mid-save last time; it cut off the unfinished part. Anything missing comes back from the community.".into(),
                    action: None,
                    action_kind: ActionKind::SelfRepairs,
                },
            });
        }
        Ok(c)
    }

    /// Runs `pooch doctor`'s checks on this computer (without contacting
    /// anyone).
    pub async fn doctor(&self) -> Result<Vec<DoctorFinding>, ClientError> {
        self.run_doctor(false).await
    }

    /// Like [`Client::doctor`], but repairs what it safely can (today:
    /// secret files that others on this computer could read), as
    /// `pooch doctor --fix` does.
    pub async fn doctor_fix(&self) -> Result<Vec<DoctorFinding>, ClientError> {
        self.run_doctor(true).await
    }

    async fn run_doctor(&self, fix: bool) -> Result<Vec<DoctorFinding>, ClientError> {
        let opts = pooch_core::doctor::DoctorOptions {
            data: self.data.clone(),
            source: self.source,
            check_server: false,
            port_mapping: false,
            tunnel: false,
            fix,
            make_invite: false,
        };
        // It reads whole files, so it stays off the threads that keep the
        // connections going.
        let rt = tokio::runtime::Handle::current();
        aside(move || {
            let facts = rt.block_on(pooch_core::doctor::gather(&opts));
            pooch_doctor::diagnose(&facts).iter().map(finding).collect()
        })
        .await
    }
}

/// Runs the check-up's `work` where it may block. If it breaks off, that
/// is an ordinary error: an app would wait for its answer for good.
async fn aside<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, ClientError> {
    tokio::task::spawn_blocking(work).await.map_err(|_| {
        ClientError::new(
            "doctor.broke_off",
            "The check-up stopped because of a mistake in Pooch.",
            "Try again. If it keeps happening, close Pooch and open it again.",
        )
    })
}

#[cfg(test)]
#[test]
fn every_start_erases_what_joins_that_are_over_left() {
    let d = tempfile::tempdir().unwrap();
    let dir = d.path().join("joining");
    std::fs::create_dir(&dir).unwrap();
    // One nobody can go on from, such as an older version's.
    std::fs::write(dir.join("ab.cbor"), "old").unwrap();
    Client::open(Some(d.path())).unwrap();
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
}

#[cfg(test)]
#[tokio::test]
async fn a_check_up_that_panics_is_an_ordinary_error() {
    let broken = aside(|| assert_eq!(1, 2, "on purpose")).await;
    assert_eq!(broken.map_err(|e| e.code), Err("doctor.broke_off".into()));
}

/// A community served from this computer.
#[derive(Debug)]
pub struct Host {
    running: RunningHost,
}

impl Host {
    /// The invite link made when it started (works for 7 days). Empty if
    /// the owner hasn't saved their recovery code yet (spike 17).
    pub fn first_link(&self) -> &str {
        &self.running.link
    }

    /// How people reach it, in plain words.
    pub fn reach(&self) -> String {
        self.running.reach.summary()
    }

    /// How people reach it: the case, a plain sentence, and whether
    /// people outside this network can probably join.
    pub fn reach_info(&self) -> HostReach {
        convert::host_reach(&self.running.reach)
    }

    /// Who is connected right now, and how many invites are open.
    pub async fn status(&self) -> Result<HostStatus, ClientError> {
        let s = self.running.status().await?;
        Ok(HostStatus {
            online: s.connected.iter().map(hex).collect(),
            open_invites: s.open_invites,
            file_limits: FileLimits {
                max_file: s.file_limits.max_file,
                max_total: s.file_limits.max_total,
            },
            files_used: s.files_used,
        })
    }

    /// Changes the limits on files (spike 9). Files already there stay.
    pub async fn set_file_limits(&self, limits: FileLimits) -> Result<(), ClientError> {
        Ok(self
            .running
            .set_file_limits(pooch_core::files::FileLimits {
                max_file: limits.max_file,
                max_total: limits.max_total,
            })
            .await?)
    }

    /// A new invite link.
    pub async fn create_invite(&self, days: u64, uses: Option<u32>) -> Result<String, ClientError> {
        Ok(self
            .running
            .create_invite(days.clamp(1, 30) * 86_400, uses)
            .await?)
    }

    /// Stops serving (everything is saved).
    pub async fn stop(self) -> Result<(), ClientError> {
        Ok(self.running.stop().await?)
    }
}

type Job = Box<dyn FnOnce(&mut Actor) + Send>;

/// An open community. Cheap to share by reference; methods take `&self`.
/// Dropping it (or [`Community::close`]) stops the background task.
#[derive(Debug)]
pub struct Community {
    info: CommunityInfo,
    jobs: mpsc::Sender<Job>,
    events: broadcast::Sender<Event>,
    first: Mutex<Option<broadcast::Receiver<Event>>>,
    task: tokio::task::JoinHandle<()>,
    client: Client,
    /// When the connection attempt started.
    opened: Instant,
    /// See [`Community::first_try`].
    first_try: Duration,
}

/// Owns the session in the background task.
struct Actor {
    s: Session,
    /// When the connection attempt started (to measure how long it took).
    opened: Instant,
    /// The connect time was saved for this session.
    connect_recorded: bool,
    events: broadcast::Sender<Event>,
    /// The last thing each outbox item was reported as.
    known: HashMap<u64, OutboxEntry>,
    /// Channels and DMs this member could see, last time.
    visible: BTreeSet<LogId>,
    /// Hidden (unreadable) counts per channel, last time.
    hidden: BTreeMap<LogId, usize>,
    /// The channels whose keys are here, as the app was last told.
    ready: BTreeSet<LogId>,
    /// A channel still waits for its keys, and when that was looked at.
    keys_missing: bool,
    keys_looked: Instant,
    /// When something about keys, or a message without one, last came in.
    keys_came: Option<Instant>,
    offline_since: Option<Instant>,
    warned_offline: bool,
    /// Spike 8: messages sent to the app as pending (not yet anchored),
    /// watched until they settle.
    anchor_pending: BTreeMap<EntryId, LogId>,
    /// Spike 13: what the server had when we connected isn't all here yet
    /// (or we aren't connected).
    catching_up: bool,
    /// What the app was last told about lookalikes, whom you checked and
    /// whom to be careful about.
    told: BTreeMap<IdentityId, Told>,
    /// The community state `told` was worked out from.
    told_at: Arc<CommunityState>,
    /// What the connection is called.
    signal: Signal,
    /// For tests: whether there is a network, instead of asking.
    route: Option<bool>,
    /// What the app was last told about your recovery code (spike 17).
    code: CodeWatch,
    /// What it was last told about private conversations.
    private: private::Told,
}

/// Which messages [`Community::page`] is about.
enum At {
    /// The newest.
    End,
    Before(String),
    After(String),
    Around(String),
}

impl Community {
    fn spawn(mut s: Session, info: CommunityInfo, client: Client) -> Community {
        s.core.enable_events();
        let (events, first) = broadcast::channel(EVENT_BUFFER);
        let (jobs, mut rx) = mpsc::channel::<Job>(64);
        let visible = s.core.channels().iter().map(|c| c.id).collect();
        let opened = Instant::now();
        let first_try = first_try_for(s.core.last_connect_ms());
        // From what's saved, before the first turn: every change after
        // this comes as an event.
        let told = s.core.told_about();
        let told_at = s.core.state();
        let mut actor = Actor {
            s,
            opened,
            connect_recorded: false,
            events: events.clone(),
            known: HashMap::new(),
            visible,
            hidden: BTreeMap::new(),
            ready: BTreeSet::new(),
            keys_missing: true,
            keys_looked: Instant::now(),
            keys_came: None,
            offline_since: None,
            warned_offline: false,
            anchor_pending: BTreeMap::new(),
            catching_up: true,
            told,
            told_at,
            signal: Signal::new(opened),
            route: None,
            code: CodeWatch::new(),
            private: private::Told::default(),
        };
        // (From what's saved, like the rest.)
        let _ = actor.look_at_code();
        actor.hidden = actor.hidden_counts();
        // (Nobody listens yet.)
        let _ = actor.keys_changes();
        let running = client.running.clone();
        let data = client.data.clone();
        let task = tokio::spawn(async move {
            // Held until the connection is closed.
            let _running = running;
            let mut tidy = tokio::time::interval(TIDY_EVERY);
            loop {
                tokio::select! {
                    _ = tidy.tick() => forget_old_joins(&data),
                    job = rx.recv() => match job {
                        Some(job) => {
                            job(&mut actor);
                            if let Err(e) = actor.s.flush() {
                                actor.warn_error(&e);
                            }
                        }
                        None => break,
                    },
                    r = actor.s.turn() => {
                        if let Err(e) = r {
                            actor.warn_error(&e);
                            tokio::time::sleep(Duration::from_secs(1)).await;
                        }
                    }
                }
                actor.translate();
            }
            actor.s.close().await;
        });
        Community {
            info,
            jobs,
            events,
            first: Mutex::new(Some(first)),
            task,
            client,
            opened,
            first_try,
        }
    }

    /// How long a first connection attempt gets before
    /// [`Community::wait_online`] gives up: [`first_try_for`] this
    /// profile's last measured connect time.
    pub fn first_try(&self) -> Duration {
        self.first_try
    }

    /// Which community.
    pub fn info(&self) -> &CommunityInfo {
        &self.info
    }

    /// The event stream. The first call gets every event since the
    /// community was opened; later calls get events from then on.
    pub fn subscribe(&self) -> broadcast::Receiver<Event> {
        let first = self
            .first
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        first.unwrap_or_else(|| self.events.subscribe())
    }

    async fn call<R: Send + 'static>(
        &self,
        f: impl FnOnce(&mut Actor) -> R + Send + 'static,
    ) -> Result<R, ClientError> {
        let (tx, rx) = oneshot::channel();
        self.jobs
            .send(Box::new(move |a: &mut Actor| {
                let _ = tx.send(f(a));
            }))
            .await
            .map_err(|_| ClientError::closed())?;
        rx.await.map_err(|_| ClientError::closed())
    }

    async fn try_call<R: Send + 'static>(
        &self,
        f: impl FnOnce(&mut Actor) -> Result<R, ClientError> + Send + 'static,
    ) -> Result<R, ClientError> {
        self.call(f).await?
    }

    /// You, in this community.
    pub async fn me(&self) -> Result<MemberInfo, ClientError> {
        self.call(|a| member(&a.s.core, &a.s.core.identity())).await
    }

    /// Members with display names and roles, the owner first.
    pub async fn members(&self) -> Result<Vec<MemberInfo>, ClientError> {
        self.call(|a| members(&a.s.core)).await
    }

    /// Open channels, restricted channels you're in, then your DMs.
    pub async fn channels(&self) -> Result<Vec<ChannelInfo>, ClientError> {
        self.call(|a| {
            let mut all = channels(&a.s.core);
            all.extend(a.private_channels());
            all
        })
        .await
    }

    /// The connection.
    pub async fn connection(&self) -> Result<ConnectionStatus, ClientError> {
        self.call(|a| {
            a.signal
                .status(a.s.core.auth(), a.s.is_offline(), Instant::now())
        })
        .await
    }

    /// Tries to connect now instead of when the next try is due: the
    /// community's server has just come up on this computer.
    pub async fn connect_now(&self) -> Result<(), ClientError> {
        self.call(|a| a.s.redial()).await
    }

    /// Makes this community believe that the computer has a network or
    /// has none (tests).
    #[doc(hidden)]
    pub async fn pretend_network(&self, there: bool) -> Result<(), ClientError> {
        self.call(move |a| a.route = Some(there)).await
    }

    /// Connected and holding everything the server announced.
    pub async fn is_caught_up(&self) -> Result<bool, ClientError> {
        self.call(|a| a.s.core.caught_up()).await
    }

    /// Not connected, or still getting what was missed (spike 13):
    /// [`Event::CaughtUp`] says when that is over. Unlike
    /// [`Community::is_caught_up`], a new message on its way here doesn't
    /// count.
    pub async fn is_catching_up(&self) -> Result<bool, ClientError> {
        self.call(|a| a.catching_up).await
    }

    /// Waits until connected and caught up; `false` after `limit`.
    pub async fn wait_caught_up(&self, limit: Duration) -> Result<bool, ClientError> {
        let until = Instant::now() + limit;
        loop {
            if self.is_caught_up().await? {
                return Ok(true);
            }
            if Instant::now() >= until {
                return Ok(false);
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// Like [`Community::wait_caught_up`], but an unreachable server costs
    /// only the first try: if the server hasn't answered at all by
    /// [`Community::first_try`] after opening (or turned this device
    /// away, or the app works offline), returns `false` at once. Once it
    /// answers, waits up to `limit` from opening to catch up, and until the
    /// keys that came along are in use, so that the first look at the
    /// messages shows them. For an app or command that can work from saved
    /// data; joining needs the network and waits longer.
    pub async fn wait_online(&self, limit: Duration) -> Result<bool, ClientError> {
        let first_try = self.opened + self.first_try;
        let until = self.opened + limit.max(self.first_try);
        loop {
            let (caught_up, answered, hopeless) = self
                .call(|a| {
                    let auth = a.s.core.auth();
                    (
                        a.s.core.caught_up() && a.s.core.keys_looked_at(),
                        matches!(auth, AuthState::Authenticating | AuthState::Ready),
                        matches!(auth, AuthState::Refused { .. }) || a.s.is_offline(),
                    )
                })
                .await?;
            if caught_up {
                return Ok(true);
            }
            let now = Instant::now();
            if hopeless || (!answered && now >= first_try) || now >= until {
                return Ok(false);
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    /// Works offline (or back online): see
    /// [`pooch_core::net::Session::set_offline`].
    pub async fn set_offline(&self, offline: bool) -> Result<(), ClientError> {
        self.call(move |a| {
            a.s.set_offline(offline);
            let status = connection(a.s.core.auth(), a.s.is_offline());
            let _ = a.events.send(Event::Connection { status });
        })
        .await
    }

    /// A page of messages, oldest first: the newest `limit`, or the
    /// `limit` before the message `before`. `channel` is an ID from
    /// [`Community::channels`], or an address (`general`, `#general`,
    /// `@member-3fa2c1`, `dm-3fa2…`, a task title).
    pub async fn messages(
        &self,
        channel: &str,
        before: Option<&str>,
        limit: usize,
    ) -> Result<MessagePage, ClientError> {
        let at = before.map_or(At::End, |b| At::Before(b.into()));
        self.page(channel, at, limit).await
    }

    /// The `limit` messages after the message `after` (spike 11).
    pub async fn messages_after(
        &self,
        channel: &str,
        after: &str,
        limit: usize,
    ) -> Result<MessagePage, ClientError> {
        self.page(channel, At::After(after.into()), limit).await
    }

    /// `limit` messages with `message` about in the middle: to go to a
    /// message found by [`Community::search`] (spike 11).
    pub async fn messages_around(
        &self,
        channel: &str,
        message: &str,
        limit: usize,
    ) -> Result<MessagePage, ClientError> {
        self.page(channel, At::Around(message.into()), limit).await
    }

    async fn page(&self, channel: &str, at: At, limit: usize) -> Result<MessagePage, ClientError> {
        let channel = channel.to_string();
        self.try_call(move |a| {
            if let Some(talk) = a.private_talk(&channel) {
                return a.private_page(&talk, &at, limit);
            }
            let core = &a.s.core;
            let log = a.resolve(&channel)?;
            let info = convert::channel(core, &log).ok_or_else(|| ClientError {
                code: "not_found".into(),
                message: "You're not in that conversation, so you can't read it.".into(),
                action: "Ask an admin to add you, or see `pooch channel list` for yours.".into(),
            })?;
            let waiting = || {
                core.outbox()
                    .items()
                    .filter(|i| i.log == log && !matches!(i.state, OutboxState::Sent(_)))
                    .map(|i| outbox_entry(core, i))
                    .collect()
            };
            let of = core.thread_info(&log);
            let root = of.as_ref().and_then(|t| {
                let Target::Entry(root) = t.root else {
                    return None;
                };
                let v = core.view(&t.channel)?;
                let m = v.messages.iter().find(|m| m.id == root)?;
                Some(message(core, &v, m))
            });
            let thread = of.map(|t| convert::thread(core, t));
            // Also a thread that isn't sent yet: all of it is in the outbox.
            let Some(v) = core.view(&log) else {
                return Ok(MessagePage {
                    channel: info,
                    messages: Vec::new(),
                    more_before: false,
                    more_after: false,
                    hidden: 0,
                    pending: waiting(),
                    thread,
                    root,
                    changes: Vec::new(),
                    approvals: Vec::new(),
                });
            };
            let (limit, all) = (limit.max(1), v.messages.len());
            let find = |id: &str| {
                v.messages
                    .iter()
                    .position(|m| m.id.to_hex().starts_with(id))
                    .ok_or_else(|| {
                        ClientError::not_found(
                            "There's no such message here.",
                            "Start from a message ID in this conversation.",
                        )
                    })
            };
            let start = match &at {
                At::End => all.saturating_sub(limit),
                At::Before(id) => find(id)?.saturating_sub(limit),
                At::After(id) => find(id)? + 1,
                At::Around(id) => find(id)?
                    .saturating_sub(limit / 2)
                    .min(all.saturating_sub(limit)),
            };
            let end = match &at {
                At::Before(id) => find(id)?,
                _ => (start + limit).min(all),
            };
            // Spike 8: watch the not-yet-anchored ones shown, to update
            // them when they settle.
            let watch: Vec<EntryId> = v
                .messages
                .iter()
                .filter(|m| m.pending)
                .map(|m| m.id)
                .collect();
            let pending = if end == all { waiting() } else { Vec::new() };
            let page = MessagePage {
                channel: info,
                messages: v.messages[start..end]
                    .iter()
                    .map(|m| message(core, &v, m))
                    .collect(),
                more_before: start > 0,
                more_after: end < all,
                hidden: v.hidden,
                pending,
                thread,
                root,
                changes: changes(core, &v),
                approvals: v.approvals.iter().map(|r| approval(core, r)).collect(),
            };
            for id in watch {
                a.anchor_pending.insert(id, log);
            }
            Ok(page)
        })
        .await
    }

    async fn queue(&self, channel: &str, draft: Draft) -> Result<OutboxEntry, ClientError> {
        self.queue_files(channel, draft, Vec::new()).await
    }

    async fn queue_files(
        &self,
        channel: &str,
        draft: Draft,
        files: Vec<Prepared>,
    ) -> Result<OutboxEntry, ClientError> {
        let channel = channel.to_string();
        self.try_call(move |a| {
            if let Some(talk) = a.private_talk(&channel) {
                if !files.is_empty() {
                    return Err(ClientError::new(
                        "private.no_files",
                        "Files can't go into a private conversation yet.",
                        "Send the text alone, or use a channel for the file.",
                    ));
                }
                return a.private_queue(&talk, draft);
            }
            let log = a.resolve(&channel)?;
            let posted = if files.is_empty() {
                a.s.core.queue(log, draft)?
            } else {
                a.s.core.queue_with_files(log, draft, files)?
            };
            a.translate();
            let core = &a.s.core;
            Ok(match core.outbox().get(posted.item) {
                Some(i) => outbox_entry(core, i),
                None => a
                    .known
                    .get(&posted.item)
                    .cloned()
                    .unwrap_or_else(|| gone_entry(posted.item, hex(&log), OutboxKind::Other)),
            })
        })
        .await
    }

    async fn target(&self, channel: &str, r: MessageRef) -> Result<Target, ClientError> {
        match r {
            MessageRef::Pending(i) => Ok(Target::Queued(i)),
            MessageRef::Id(prefix) => {
                let channel = channel.to_string();
                self.try_call(move |a| {
                    if let Some(talk) = a.private_talk(&channel) {
                        return a.private_find(&talk, &prefix).map(Target::Entry);
                    }
                    let log = a.resolve(&channel)?;
                    a.find_message(&log, &prefix).map(Target::Entry)
                })
                .await
            }
        }
    }

    /// Posts a message, maybe as a reply. It goes out now if it can, or
    /// waits in the outbox.
    pub async fn send(
        &self,
        channel: &str,
        text: &str,
        reply_to: Option<MessageRef>,
    ) -> Result<OutboxEntry, ClientError> {
        self.post(
            channel,
            NewMessage {
                text: text.into(),
                reply_to,
                mentions: Vec::new(),
            },
        )
        .await
    }

    /// Posts a message with everything a composer can set: a reply, and
    /// mentions (the people mentioned get a mention badge). It goes out
    /// now if it can, or waits in the outbox.
    pub async fn post(&self, channel: &str, msg: NewMessage) -> Result<OutboxEntry, ClientError> {
        let draft = self.draft(channel, msg).await?;
        self.queue(channel, draft).await
    }

    async fn draft(&self, channel: &str, msg: NewMessage) -> Result<Draft, ClientError> {
        let reply_to = match msg.reply_to {
            Some(r) => Some(self.target(channel, r).await?),
            None => None,
        };
        let who = msg.mentions;
        let mentions = if who.is_empty() {
            Vec::new()
        } else {
            self.try_call(move |a| {
                let core = &a.s.core;
                let mut ids = Vec::new();
                for w in &who {
                    let id = match parse_id(w) {
                        Some(id) => id,
                        None => core.find_member(w)?,
                    };
                    if !ids.contains(&id) {
                        ids.push(id);
                    }
                }
                Ok(ids)
            })
            .await?
        };
        Ok(Draft::Message {
            text: msg.text,
            reply_to,
            mentions,
        })
    }

    /// Edits one of your messages (rewrites it if it isn't sent yet).
    pub async fn edit(
        &self,
        channel: &str,
        target: MessageRef,
        text: &str,
    ) -> Result<OutboxEntry, ClientError> {
        let target = self.target(channel, target).await?;
        self.queue(
            channel,
            Draft::Edit {
                target,
                text: text.into(),
            },
        )
        .await
    }

    /// Deletes a message: one of yours (discards it if it isn't sent yet),
    /// or in a channel, as a moderator or above, anyone's (spike 10).
    pub async fn delete(
        &self,
        channel: &str,
        target: MessageRef,
    ) -> Result<OutboxEntry, ClientError> {
        let target = self.target(channel, target).await?;
        self.queue(channel, Draft::Delete { target }).await
    }

    /// Adds (`on`) or removes a reaction.
    pub async fn react(
        &self,
        channel: &str,
        target: MessageRef,
        emoji: &str,
        on: bool,
    ) -> Result<OutboxEntry, ClientError> {
        let target = self.target(channel, target).await?;
        self.queue(
            channel,
            Draft::React {
                target,
                emoji: emoji.into(),
                on,
            },
        )
        .await
    }

    /// Everything in the outbox, oldest first.
    pub async fn outbox(&self) -> Result<Vec<OutboxEntry>, ClientError> {
        self.call(|a| {
            let core = &a.s.core;
            let all = core.outbox().items().map(|i| outbox_entry(core, i));
            all.chain(a.private_outbox()).collect()
        })
        .await
    }

    /// Tries a "not sent" item again.
    pub async fn retry(&self, item: u64) -> Result<(), ClientError> {
        self.try_call(move |a| {
            if a.private_retry(item)? {
                return Ok(());
            }
            Ok(a.s.core.retry(item)?)
        })
        .await
    }

    /// Discards an item that hasn't gone out.
    pub async fn discard(&self, item: u64) -> Result<(), ClientError> {
        self.try_call(move |a| {
            if a.private_discard(item)? {
                return Ok(());
            }
            Ok(a.s.core.discard(item)?)
        })
        .await
    }

    /// Waits until an outbox item is confirmed by the community (or not
    /// sent, or discarded), up to `limit`; returns where it stands.
    pub async fn wait_sent(&self, item: u64, limit: Duration) -> Result<OutboxStatus, ClientError> {
        let until = Instant::now() + limit;
        loop {
            let st = self
                .call(move |a| {
                    if let Some(status) = a.private_status(item) {
                        return status;
                    }
                    let core = &a.s.core;
                    match core.outbox().get(item) {
                        Some(i) => outbox_entry(core, i).status,
                        None => a
                            .known
                            .get(&item)
                            .map(|e| e.status.clone())
                            .unwrap_or(OutboxStatus::Discarded),
                    }
                })
                .await?;
            let done = matches!(
                st,
                OutboxStatus::Delivered { .. }
                    | OutboxStatus::NotSent { .. }
                    | OutboxStatus::Discarded
            );
            if done || Instant::now() >= until {
                return Ok(st);
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// Creates a channel (admins); restricted ones start with just you.
    pub async fn create_channel(
        &self,
        name: &str,
        restricted: bool,
    ) -> Result<ChannelInfo, ClientError> {
        let name = name.to_string();
        self.try_call(move |a| {
            let id = a.s.core.create_channel(&name, restricted)?;
            a.translate();
            convert::channel(&a.s.core, &id).ok_or_else(|| {
                ClientError::not_found(
                    "The channel was made, but it isn't visible here yet.",
                    "Look again in a moment.",
                )
            })
        })
        .await
    }

    /// Renames a channel (admins). History stays.
    pub async fn rename_channel(
        &self,
        channel: &str,
        name: &str,
    ) -> Result<ChannelInfo, ClientError> {
        let (channel, name) = (channel.to_string(), name.to_string());
        self.try_call(move |a| {
            let log = a.resolve(&channel)?;
            a.s.core.rename_channel(log, &name)?;
            a.translate();
            convert::channel(&a.s.core, &log).ok_or_else(|| {
                ClientError::not_found(
                    "The channel was renamed, but it isn't visible here any more.",
                    "Look again in a moment.",
                )
            })
        })
        .await
    }

    /// Adds and removes people in a restricted channel (admins). People
    /// are named as [`Community::members`] shows them, or by ID start.
    pub async fn set_channel_members(
        &self,
        channel: &str,
        add: &[String],
        remove: &[String],
    ) -> Result<ChannelInfo, ClientError> {
        let (channel, add, remove) = (channel.to_string(), add.to_vec(), remove.to_vec());
        self.try_call(move |a| {
            let log = a.resolve(&channel)?;
            let core = &mut a.s.core;
            let add = add
                .iter()
                .map(|w| core.find_member(w))
                .collect::<Result<Vec<_>, _>>()?;
            let remove = remove
                .iter()
                .map(|w| core.find_member(w))
                .collect::<Result<Vec<_>, _>>()?;
            core.set_channel_members(log, &add, &remove)?;
            a.translate();
            convert::channel(&a.s.core, &log).ok_or_else(|| {
                ClientError::not_found(
                    "Done. You're no longer in that channel, so you can't see it now.",
                    "Ask another admin to add you back if that was a mistake.",
                )
            })
        })
        .await
    }

    /// The DM with these people, opened if there isn't one yet.
    pub async fn open_dm(&self, people: &[String]) -> Result<ChannelInfo, ClientError> {
        let people = people.to_vec();
        self.try_call(move |a| {
            let core = &a.s.core;
            let mut ids = Vec::new();
            for p in &people {
                ids.extend(core.parse_people(&format!("@{}", p.trim_start_matches('@')))?);
            }
            if let Some(info) = a.private_open(&ids)? {
                return Ok(info);
            }
            let (dm, _) = a.s.core.open_dm(&ids)?;
            a.translate();
            convert::channel(&a.s.core, &dm).ok_or_else(|| {
                ClientError::not_found(
                    "The DM was opened, but it isn't visible here yet.",
                    "Look again in a moment.",
                )
            })
        })
        .await
    }

    /// Sets your display name (and avatar: `hue:N` or an emoji) in this
    /// community. Everyone in the community sees it. An empty name goes
    /// back to the one derived from your key.
    pub async fn set_profile(
        &self,
        name: &str,
        avatar: Option<&str>,
    ) -> Result<MemberInfo, ClientError> {
        let (name, avatar) = (name.to_string(), avatar.map(str::to_string));
        self.try_call(move |a| {
            a.s.core.set_profile(&name, avatar.as_deref())?;
            a.translate();
            Ok(member(&a.s.core, &a.s.core.identity()))
        })
        .await
    }

    /// Sets (or with `None` clears) your private nickname for someone.
    /// It stays on this device.
    pub async fn set_nickname(
        &self,
        who: &str,
        nickname: Option<&str>,
    ) -> Result<MemberInfo, ClientError> {
        let (who, nick) = (who.to_string(), nickname.map(str::to_string));
        self.try_call(move |a| {
            let id = a.member_id(&who)?;
            a.s.core.set_nickname(id, nick.as_deref())?;
            Ok(a.tell_about(id))
        })
        .await
    }

    /// Remembers that you compared numbers with someone
    /// ([`Community::safety_number`]) and whether they matched; `None`
    /// forgets it (spike 14). It stays on this device: nobody else, no
    /// server and no agent is told.
    pub async fn set_check(
        &self,
        who: &str,
        matched: Option<bool>,
    ) -> Result<MemberInfo, ClientError> {
        let who = who.to_string();
        self.try_call(move |a| {
            // People who left too, so that a mark can be taken back.
            let id = a.person_id(&who)?;
            a.s.core.set_check(id, matched)?;
            Ok(a.tell_about(id))
        })
        .await
    }

    /// The safety number you and someone compare (in person or on a
    /// call) to check that each of you sees the other's real key.
    pub async fn safety_number(&self, who: &str) -> Result<String, ClientError> {
        let who = who.to_string();
        self.try_call(move |a| {
            let id = a.member_id(&who)?;
            Ok(a.s.core.safety_number(&id))
        })
        .await
    }

    /// Who's around now (online or idle).
    pub async fn presence(&self) -> Result<Vec<MemberPresence>, ClientError> {
        self.call(|a| here(&a.s.core)).await
    }

    /// "Appear offline": you stay connected, but nobody sees you online.
    /// Remembered on this device.
    pub async fn set_appear_offline(&self, hidden: bool) -> Result<(), ClientError> {
        self.try_call(move |a| Ok(a.s.core.set_appear_offline(hidden)?))
            .await
    }

    /// True if you chose to appear offline.
    pub async fn appears_offline(&self) -> Result<bool, ClientError> {
        self.call(|a| a.s.core.appears_offline()).await
    }

    /// Idle (away from the keyboard) or back. Ignored while you appear
    /// offline.
    pub async fn set_idle(&self, idle: bool) -> Result<(), ClientError> {
        self.call(move |a| a.s.core.set_idle(idle)).await
    }

    /// Sets a channel's topic, or clears it with "" (admins).
    pub async fn set_topic(&self, channel: &str, topic: &str) -> Result<ChannelInfo, ClientError> {
        let (channel, topic) = (channel.to_string(), topic.to_string());
        self.try_call(move |a| {
            let log = a.resolve(&channel)?;
            a.s.core.set_topic(log, &topic)?;
            a.translate();
            convert::channel(&a.s.core, &log).ok_or_else(|| {
                ClientError::not_found(
                    "The topic was set, but the channel isn't visible here any more.",
                    "Look again in a moment.",
                )
            })
        })
        .await
    }

    /// Restricts a channel to these people and you (admins). Everyone
    /// else stops receiving it: the channel's encryption key changes, so
    /// they can't read anything new. What they could read before stays
    /// on their devices.
    pub async fn restrict_channel(
        &self,
        channel: &str,
        people: &[String],
    ) -> Result<ChannelInfo, ClientError> {
        let (channel, people) = (channel.to_string(), people.to_vec());
        self.try_call(move |a| {
            let log = a.resolve(&channel)?;
            let ids = people
                .iter()
                .map(|w| a.member_id(w))
                .collect::<Result<Vec<_>, _>>()?;
            a.s.core.set_restricted(log, Some(ids))?;
            a.translate();
            convert::channel(&a.s.core, &log).ok_or_else(|| {
                ClientError::not_found(
                    "The channel was restricted, but it isn't visible here any more.",
                    "Look again in a moment.",
                )
            })
        })
        .await
    }

    /// Opens a restricted channel to every member again (admins).
    /// Whether they can read what was said while it was restricted
    /// follows the community's history setting.
    pub async fn open_channel(&self, channel: &str) -> Result<ChannelInfo, ClientError> {
        let channel = channel.to_string();
        self.try_call(move |a| {
            let log = a.resolve(&channel)?;
            a.s.core.set_restricted(log, None)?;
            a.translate();
            convert::channel(&a.s.core, &log).ok_or_else(|| {
                ClientError::not_found(
                    "The channel was opened, but it isn't visible here yet.",
                    "Look again in a moment.",
                )
            })
        })
        .await
    }

    /// Pauses (`true`) or resumes one of your agents. A paused agent
    /// can't post.
    pub async fn pause_agent(&self, agent: &str, paused: bool) -> Result<MemberInfo, ClientError> {
        let agent = agent.to_string();
        self.try_call(move |a| {
            let id = a.member_id(&agent)?;
            a.s.core.pause_agent(id, paused)?;
            a.translate();
            Ok(member(&a.s.core, &id))
        })
        .await
    }

    /// Mutes (`true`) or unmutes an agent (admins). A muted agent can't
    /// post anywhere in the community.
    pub async fn mute_agent(&self, agent: &str, muted: bool) -> Result<MemberInfo, ClientError> {
        let agent = agent.to_string();
        self.try_call(move |a| {
            let id = a.member_id(&agent)?;
            a.s.core.mute_agent(id, muted)?;
            a.translate();
            Ok(member(&a.s.core, &id))
        })
        .await
    }

    /// Lets an agent open files people send (`true`), or stops it (spike
    /// 9). It needs both the person who runs it and the admins; you
    /// answer for whichever you are.
    pub async fn set_agent_files(
        &self,
        agent: &str,
        allowed: bool,
    ) -> Result<MemberInfo, ClientError> {
        let agent = agent.to_string();
        self.try_call(move |a| {
            let id = a.member_id(&agent)?;
            a.s.core.set_agent_attachments(id, allowed)?;
            a.translate();
            Ok(member(&a.s.core, &id))
        })
        .await
    }

    /// Agents' approval requests in a channel, oldest first.
    pub async fn approvals(&self, channel: &str) -> Result<Vec<ApprovalInfo>, ClientError> {
        let channel = channel.to_string();
        self.try_call(move |a| {
            let log = a.resolve(&channel)?;
            let core = &a.s.core;
            Ok(core
                .approvals(&log)
                .iter()
                .map(|r| approval(core, r))
                .collect())
        })
        .await
    }

    /// Approves (`true`) or denies an agent's request (its owner, or an
    /// admin when the agent asked admins too).
    pub async fn answer_approval(
        &self,
        channel: &str,
        request: &str,
        approve: bool,
    ) -> Result<OutboxEntry, ClientError> {
        let (channel, request) = (channel.to_string(), request.to_string());
        let posted = self
            .try_call(move |a| {
                let log = a.resolve(&channel)?;
                let p = request.trim().to_ascii_lowercase();
                let ids: Vec<EntryId> =
                    a.s.core
                        .approvals(&log)
                        .iter()
                        .map(|r| r.id)
                        .filter(|id| p.len() >= 8 && id.to_hex().starts_with(&p))
                        .collect();
                let [id] = ids.as_slice() else {
                    return Err(ClientError::not_found(
                        "There's no approval request with that ID here.",
                        "Use the ID shown on the request.",
                    ));
                };
                let posted = a.s.core.answer_approval(log, *id, approve)?;
                a.translate();
                Ok(posted.item)
            })
            .await?;
        self.call(move |a| {
            let core = &a.s.core;
            match core.outbox().get(posted) {
                Some(i) => outbox_entry(core, i),
                None => a
                    .known
                    .get(&posted)
                    .cloned()
                    .unwrap_or_else(|| gone_entry(posted, String::new(), OutboxKind::Approval)),
            }
        })
        .await
    }

    /// A new invite link (asks the community's server; needs a
    /// connection).
    pub async fn create_invite(&self, days: u64, uses: Option<u32>) -> Result<String, ClientError> {
        self.call(move |a| a.s.core.request_invite(days.clamp(1, 30) * 86_400, uses))
            .await?;
        let until = Instant::now() + INVITE_WAIT;
        loop {
            let r = self
                .call(|a| match a.s.core.invite_result() {
                    None => None,
                    Some(Ok(link)) => Some(Ok(link.clone())),
                    Some(Err(e)) => Some(Err(ClientError {
                        code: e.code(),
                        message: e.to_string(),
                        action: e.action().into(),
                    })),
                })
                .await?;
            if let Some(r) = r {
                return r;
            }
            if Instant::now() >= until {
                return Err(CoreError::Timeout("the community to make an invite").into());
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// Runs the doctor's checks; problems also go out as
    /// [`Event::DoctorWarning`].
    pub async fn doctor(&self) -> Result<Vec<DoctorFinding>, ClientError> {
        let found = self.client.doctor().await?;
        let problems: Vec<DoctorFinding> = found
            .iter()
            .filter(|f| f.level == Level::Problem)
            .cloned()
            .collect();
        for f in problems {
            let _ = self.events.send(Event::DoctorWarning { finding: f });
        }
        Ok(found)
    }

    /// Waits until everything written here has reached the server, as
    /// its signed statement confirms (and nothing is left to fetch), up
    /// to `limit`. `false` if offline or still busy.
    pub async fn wait_synced(&self, limit: Duration) -> Result<bool, ClientError> {
        let until = Instant::now() + limit;
        loop {
            let done = self
                .call(|a| {
                    a.s.core.synced()
                        && a.s.core.server_has_ours()
                        && a.s.core.code_heard()
                        && a.s.core.private_all_sent()
                        && !a
                            .s
                            .core
                            .outbox()
                            .items()
                            .any(|i| !matches!(i.state, OutboxState::NotSent(_)))
                })
                .await?;
            if done {
                return Ok(true);
            }
            // Being behind for a moment isn't being offline: a removal makes
            // the server announce new keys, just as we wait for its word.
            let online = self.call(|a| *a.s.core.auth() == AuthState::Ready).await?;
            if !online || Instant::now() >= until {
                return Ok(false);
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// Stops the background task, giving work in flight up to five
    /// seconds to reach the server if connected. Everything is saved
    /// either way, and goes out next time.
    pub async fn close(self) {
        let _ = self.wait_synced(Duration::from_secs(5)).await;
        drop(self.jobs);
        let _ = self.task.await;
    }
}

fn parse_status(s: &str) -> Option<pooch_wire::body::TaskStatus> {
    use pooch_wire::body::TaskStatus;
    match s
        .trim()
        .to_ascii_lowercase()
        .replace([' ', '-'], "_")
        .as_str()
    {
        "open" => Some(TaskStatus::Open),
        "in_progress" | "doing" | "started" => Some(TaskStatus::InProgress),
        "blocked" => Some(TaskStatus::Blocked),
        "done" | "closed" => Some(TaskStatus::Done),
        _ => None,
    }
}

impl Actor {
    /// An ID or an address to a log this member can see.
    fn resolve(&self, s: &str) -> Result<LogId, ClientError> {
        let core = &self.s.core;
        if let Some(id) = parse_id(s) {
            // A thread may be known by the ID it had before it was sent.
            let id = core.outbox().current(&id);
            if core.store().channel_of(&id).is_some() || core.outbox().unsent_thread(&id).is_some()
            {
                return Ok(id);
            }
        }
        Ok(core.find_log(s)?)
    }

    /// A member by full ID or as [`Community::members`] names them.
    fn member_id(&self, who: &str) -> Result<pooch_wire::IdentityId, ClientError> {
        match parse_id(who) {
            Some(id) if self.s.core.state().members.contains_key(&id) => Ok(id),
            _ => Ok(self.s.core.find_member(who)?),
        }
    }

    fn find_message(&self, log: &LogId, prefix: &str) -> Result<EntryId, ClientError> {
        let p = prefix.trim().to_ascii_lowercase();
        if p.len() < 8 {
            return Err(ClientError::not_found(
                "That message ID is too short to be sure which message you mean.",
                "Give at least 8 characters of it.",
            ));
        }
        let hits: Vec<EntryId> = self
            .s
            .core
            .view(log)
            .map(|v| {
                v.messages
                    .iter()
                    .map(|m| m.id)
                    .filter(|id| id.to_hex().starts_with(&p))
                    .collect()
            })
            .unwrap_or_default();
        match hits.as_slice() {
            [one] => Ok(*one),
            [] => Err(ClientError::not_found(
                "There's no message with that ID in this conversation.",
                "Check the ID against the messages shown here.",
            )),
            _ => Err(ClientError::not_found(
                "More than one message starts like that.",
                "Give more characters of the ID.",
            )),
        }
    }

    /// Works out again who looks like whom and whom to be careful about.
    /// Returns everyone for whom that changed.
    fn told_anew(&mut self) -> Vec<IdentityId> {
        let now = self.s.core.told_about();
        let old = std::mem::replace(&mut self.told, now);
        let everyone: BTreeSet<&IdentityId> = old.keys().chain(self.told.keys()).collect();
        everyone
            .into_iter()
            .filter(|id| old.get(id) != self.told.get(id))
            .copied()
            .collect()
    }

    /// After something only this device knows (a nickname, a comparison)
    /// changed what is to be said about `id`, and perhaps about others.
    fn tell_about(&mut self, id: IdentityId) -> MemberInfo {
        let mut changed = self.told_anew();
        changed.push(id);
        changed.sort();
        changed.dedup();
        for id in changed {
            self.emit(Event::MemberChanged {
                member: member(&self.s.core, &id),
            });
        }
        member(&self.s.core, &id)
    }

    fn emit(&self, e: Event) {
        let _ = self.events.send(e);
    }

    fn warn_error(&self, e: &CoreError) {
        self.emit(Event::DoctorWarning {
            finding: DoctorFinding {
                code: e.code(),
                level: Level::Problem,
                message: e.to_string(),
                action: Some(e.action().to_string()).filter(|a| !a.is_empty()),
                action_kind: match e.code().as_str() {
                    "store.locked" => ActionKind::CloseOtherApp,
                    _ => ActionKind::None,
                },
            },
        });
    }

    /// Spike 9: a file moved on. A queued message's shows as its outbox
    /// entry, anything else as a download.
    fn on_file(&mut self, id: FileId) {
        let core = &self.s.core;
        let uploading: Vec<OutboxEntry> = core
            .outbox()
            .items()
            .filter(|i| match &i.body {
                Body::Message(m) => m
                    .files
                    .iter()
                    .any(|f| f.id == id || f.thumb.as_ref().is_some_and(|t| t.id == id)),
                _ => false,
            })
            .map(|i| outbox_entry(core, i))
            .collect();
        if uploading.is_empty() {
            let progress = match core.transfer(&id) {
                Some(t) => convert::progress(t),
                // Not kept here any more (spike 11).
                None if core.file_wanted(&id) => FileProgress::default(),
                // Its message was deleted.
                None => FileProgress {
                    failed: Some("This file was deleted.".into()),
                    ..FileProgress::default()
                },
            };
            self.emit(Event::File {
                id: hex(&id),
                progress,
            });
        }
        for e in uploading {
            if self.known.get(&e.item) != Some(&e) {
                self.known.insert(e.item, e.clone());
                self.emit(Event::Outbox { item: e });
            }
        }
    }

    /// The channels whose `keys_ready` is different from what the app was
    /// told last: keys can come (or go) without anything else about the
    /// channel changing.
    fn keys_changes(&mut self) -> Vec<Event> {
        let core = &self.s.core;
        let all: BTreeSet<LogId> = core.channels().into_iter().map(|c| c.id).collect();
        let is_ready = |log: &LogId| core.can_post(log).is_ok();
        let ready: BTreeSet<LogId> = all.iter().filter(|c| is_ready(c)).copied().collect();
        let changed = ready.symmetric_difference(&self.ready);
        let changed = changed.filter_map(|log| convert::channel(core, log));
        let out = changed
            .map(|channel| Event::ChannelChanged { channel })
            .collect();
        self.keys_missing = ready.len() < all.len();
        self.ready = ready;
        self.keys_looked = Instant::now();
        out
    }

    /// While keys are coming in (right after joining or getting back in),
    /// looks now and then whether they can be used: that happens a step
    /// after they arrived. Not cheap, so not otherwise, and the messages
    /// they open are only counted for a while ([`KEYS_SETTLE`]).
    fn watch_keys(&mut self) {
        let settling = self.keys_came.is_some_and(|t| t.elapsed() < KEYS_SETTLE);
        if !(self.keys_missing || settling) || self.keys_looked.elapsed() < KEYS_LOOK_AGAIN {
            return;
        }
        let mut out = self.keys_changes();
        if settling {
            out.extend(self.unlocked());
        }
        for e in out {
            self.emit(e);
        }
    }

    /// The channels with fewer messages that can't be read than at the last
    /// look.
    fn unlocked(&mut self) -> Vec<Event> {
        let now = self.hidden_counts();
        let less = |(log, n): &(&LogId, &usize)| self.hidden.get(log).is_some_and(|old| *n < old);
        let out = now.iter().filter(less);
        let out = out
            .map(|(log, _)| Event::Unlocked { channel: hex(log) })
            .collect();
        self.hidden = now;
        out
    }

    fn hidden_counts(&self) -> BTreeMap<LogId, usize> {
        let core = &self.s.core;
        core.channels()
            .iter()
            .filter_map(|c| core.view(&c.id).map(|v| (c.id, v.hidden)))
            .collect()
    }

    /// Turns the core's events into app events.
    fn translate(&mut self) {
        // Said once, at the end: many events can mean the same.
        let mut private = false;
        while let Some(ev) = self.s.core.next_event() {
            match ev {
                CoreEvent::Stored(ids) => {
                    let was = self.told_at.clone();
                    self.on_stored(&ids);
                    private |= !Arc::ptr_eq(&was, &self.told_at);
                }
                CoreEvent::Outbox(item) => {
                    let core = &self.s.core;
                    let entry = match core.outbox().get(item) {
                        Some(i) => outbox_entry(core, i),
                        None => match self.known.get(&item) {
                            Some(k) => OutboxEntry {
                                status: OutboxStatus::Discarded,
                                ..k.clone()
                            },
                            None => continue,
                        },
                    };
                    // Spike 12: a thread that waits, or a change to a task
                    // that does, shows in lists as if it were made.
                    let of = match entry.kind {
                        OutboxKind::Thread => entry.thread.as_deref(),
                        OutboxKind::Task => Some(entry.channel.as_str()),
                        _ => None,
                    };
                    let of = of
                        .and_then(parse_id)
                        .and_then(|t| core.thread_info(&t))
                        .map(|t| convert::thread(core, t));
                    if self.known.get(&item) != Some(&entry) {
                        self.known.insert(item, entry.clone());
                        self.emit(Event::Outbox { item: entry });
                        if let Some(thread) = of {
                            self.emit(Event::Thread { thread });
                        }
                    }
                }
                CoreEvent::Delivered { item, entry } => {
                    let mut e = self.known.get(&item).cloned().unwrap_or_else(|| {
                        let store = self.s.core.store();
                        let log = store.get(&entry).map(|e| hex(&e.entry().log));
                        gone_entry(item, log.unwrap_or_default(), OutboxKind::Other)
                    });
                    e.upload = None;
                    e.status = OutboxStatus::Delivered {
                        message_id: hex(&entry),
                    };
                    self.known.insert(item, e.clone());
                    self.emit(Event::Outbox { item: e });
                }
                CoreEvent::Connection(auth) => {
                    private = true; // what waits says for what
                    if auth != AuthState::Ready {
                        self.catching_up = true;
                    }
                    let status = connection(&auth, self.s.is_offline());
                    if auth == AuthState::Ready && !self.connect_recorded {
                        self.connect_recorded = true;
                        let ms =
                            u64::try_from(self.opened.elapsed().as_millis()).unwrap_or(u64::MAX);
                        if let Err(e) = self.s.core.record_connect_ms(ms) {
                            self.warn_error(&e);
                        }
                    }
                    if let AuthState::Refused { code, message } = &auth
                        && matches!(status, ConnectionStatus::Refused { .. })
                    {
                        self.emit(Event::DoctorWarning {
                            finding: turned_away(code, message),
                        });
                    }
                    self.tell_connection(&auth);
                }
                CoreEvent::Presence => {
                    let here = here(&self.s.core);
                    self.emit(Event::Presence { here });
                }
                CoreEvent::File(id) => self.on_file(id),
                CoreEvent::LinksOff(r) => self.emit(Event::LinksOff {
                    links: moderation::links(&r),
                }),
                CoreEvent::CleanUp(p) => self.emit(Event::CleanUp {
                    clean_up: moderation::clean_up(&self.s.core, &p),
                }),
                CoreEvent::Private { talk, id } => self.private_news(&talk, &id, false),
                CoreEvent::PrivateSigned { item, talk, id } => {
                    self.private_signed(item, &talk, &id);
                }
                CoreEvent::PrivateSent(id) => {
                    if let Some(talk) = self.private_home(&id) {
                        self.private_news(&talk, &id, true);
                    }
                }
                CoreEvent::PrivateMissed(_) | CoreEvent::PrivateChanged => private = true,
                CoreEvent::DeviceNews => self.emit(Event::DeviceNews {
                    news: devices::news(&self.s.core),
                }),
            }
        }
        if private {
            self.private_refresh(None);
        }
        self.settle_pending();
        self.watch_code();
        self.watch_keys();
        let auth = self.s.core.auth().clone();
        self.tell_connection(&auth);
        // Spike 13: after the events above, so what was missed comes first.
        if *self.s.core.auth() != AuthState::Ready {
            self.catching_up = true;
        } else if self.catching_up && self.s.core.caught_up() {
            self.catching_up = false;
            self.emit(Event::CaughtUp);
        }
        // Offline for long, not by choice: say so once.
        // (Removed or banned isn't offline: spike 10.)
        let offline = *self.s.core.auth() != AuthState::Ready
            && !self.s.is_offline()
            && self.s.core.ended().is_none();
        match (offline, self.offline_since) {
            (true, None) => self.offline_since = Some(Instant::now()),
            (true, Some(t)) if !self.warned_offline && t.elapsed() >= OFFLINE_WARNING_AFTER => {
                self.warned_offline = true;
                let status = self
                    .signal
                    .status(self.s.core.auth(), false, Instant::now());
                let finding = if (status == ConnectionStatus::Offline { no_network: true }) {
                    DoctorFinding {
                        code: "network.offline".into(),
                        level: Level::Problem,
                        message: "This computer is offline. Your posts wait in the outbox.".into(),
                        action: Some("Check your Wi-Fi or network cable.".into()),
                        action_kind: ActionKind::None,
                    }
                } else {
                    DoctorFinding {
                        code: "server.unreachable".into(),
                        level: Level::Problem,
                        message: "Pooch can't reach the community's server. Your posts wait in the outbox.".into(),
                        action: Some("Ask the host whether their computer is on and running Pooch. If it is, check your internet connection, or run `pooch doctor`.".into()),
                        action_kind: ActionKind::CheckHostOnline,
                    }
                };
                self.emit(Event::DoctorWarning { finding });
            }
            (false, _) => {
                self.offline_since = None;
                self.warned_offline = false;
            }
            _ => {}
        }
    }

    /// Says what the connection is called now, if that changed.
    fn tell_connection(&mut self, auth: &AuthState) {
        let (s, route) = (&self.s, self.route);
        let has_route = || route.unwrap_or_else(|| s.has_route());
        let seen = self
            .signal
            .look(auth, s.is_offline(), Instant::now(), has_route);
        if seen.back {
            self.s.redial();
        }
        if let Some(status) = seen.status {
            self.emit(Event::Connection { status });
        }
    }

    /// Spike 8: pending messages the app was shown that have settled
    /// since (a heads statement came in): an accepted one is sent again
    /// without the mark; a rejected one is sent as deleted, so it goes.
    fn settle_pending(&mut self) {
        if self.anchor_pending.is_empty() {
            return;
        }
        let core = &self.s.core;
        let store = core.store();
        let settled: Vec<(EntryId, LogId)> = self
            .anchor_pending
            .iter()
            .filter(|(id, _)| store.status(id) != Some(EntryStatus::Pending))
            .map(|(id, log)| (*id, *log))
            .collect();
        let mut out = Vec::new();
        for (id, log) in settled {
            self.anchor_pending.remove(&id);
            let shown = core.view(&log).and_then(|v| {
                v.messages
                    .iter()
                    .find(|m| m.id == id)
                    .map(|m| message(core, &v, m))
            });
            let item = match shown {
                Some(m) => m,
                None => match convert::gone_message(core, &id) {
                    Some(m) => m,
                    None => continue,
                },
            };
            out.push(Event::Edited {
                channel: hex(&log),
                message: item,
            });
            // From now on it counts in its thread, too.
            if let Some(t) = core.thread_info(&log) {
                out.push(Event::Thread {
                    thread: convert::thread(core, t),
                });
            }
        }
        for e in out {
            self.emit(e);
        }
    }

    fn on_stored(&mut self, ids: &[EntryId]) {
        let mut by_log: BTreeMap<LogId, Vec<(EntryId, Body)>> = BTreeMap::new();
        let mut members_changed = Vec::new();
        let mut channels_changed = Vec::new();
        let mut keys_changed = false;
        {
            let core = &self.s.core;
            let store = core.store();
            for id in ids {
                // Pending (spike 8) messages show too, marked as such.
                if !store
                    .status(id)
                    .is_some_and(|s| s.is_accepted() || s == EntryStatus::Pending)
                {
                    continue;
                }
                let Some(e) = store.get(id) else { continue };
                let log = e.entry().log;
                let Some(body) = core.open_entry(id) else {
                    // Its key isn't here (yet): then it is counted, so that
                    // the app hears when it can be read.
                    keys_changed = true;
                    continue;
                };
                match &body {
                    Body::MemberAdd(b) => members_changed.push(b.identity),
                    Body::RoleSet(b) => members_changed.push(b.target),
                    Body::Ban(b) => members_changed.push(b.target),
                    Body::Unban(b) => members_changed.push(b.target),
                    Body::MemberRemove(b) => members_changed.push(b.target),
                    Body::AgentCert(b) => members_changed.push(b.agent),
                    Body::AgentCap(b) => members_changed.push(b.agent),
                    Body::ProfileSet(_) => members_changed.push(e.entry().author),
                    Body::AgentPause(b) | Body::AgentMute(b) => members_changed.push(b.agent),
                    Body::ChannelCreate(_) | Body::DmOpen(_) => channels_changed.push(*id),
                    Body::ChannelSet(b) => channels_changed.push(b.channel),
                    Body::ChannelMembers(b) => channels_changed.push(b.channel),
                    Body::KeyPackage(_)
                    | Body::MlsCommit(_)
                    | Body::MlsOrder(_)
                    | Body::HistoryGrant(_)
                    | Body::KeyBlob(_) => keys_changed = true,
                    Body::Message(_)
                    | Body::Edit(_)
                    | Body::Delete(_)
                    | Body::React(_)
                    | Body::ThreadOpen(_)
                    | Body::TaskSet(_)
                    | Body::ApprovalRequest(_)
                    | Body::ApprovalResponse(_) => by_log.entry(log).or_default().push((*id, body)),
                    _ => {}
                }
            }
        }
        // One person's name, ban or join can make someone else a lookalike,
        // or stop them being one. Compared on every change to the
        // membership log, whatever the entry (it can also undo others).
        let state = self.s.core.state();
        let changed = !Arc::ptr_eq(&state, &self.told_at);
        if changed {
            members_changed.extend(self.told_anew());
            self.code.due = true;
        }
        let core = &self.s.core;
        let mut out = Vec::new();
        if changed {
            // Spike 10: one entry can change more people than it names.
            let old = std::mem::replace(&mut self.told_at, state.clone());
            let more = moderation::affected(core, &old, &state);
            members_changed.extend(more.into_iter().filter(|id| !state.servers.contains(id)));
            members_changed.sort();
            members_changed.dedup();
            let me = core.identity();
            if old.role(&me) != state.role(&me) {
                // What we may do in each channel goes with our role.
                out.extend(
                    channels(core)
                        .into_iter()
                        .map(|channel| Event::ChannelChanged { channel }),
                );
            }
            if old.pending != state.pending {
                out.push(Event::Reviews {
                    reviews: moderation::reviews(core),
                });
            }
        }
        for m in members_changed {
            out.push(Event::MemberChanged {
                member: member(core, &m),
            });
        }
        if !channels_changed.is_empty() {
            let now: BTreeSet<LogId> = core.channels().iter().map(|c| c.id).collect();
            for c in &channels_changed {
                if let Some(info) = convert::channel(core, c) {
                    out.push(Event::ChannelChanged { channel: info });
                }
            }
            for gone in self.visible.difference(&now) {
                out.push(Event::ChannelGone { channel: hex(gone) });
            }
            // Newly visible (added to a restricted channel by someone).
            for new in now.difference(&self.visible) {
                if !channels_changed.contains(new)
                    && let Some(info) = convert::channel(core, new)
                {
                    out.push(Event::ChannelChanged { channel: info });
                }
            }
            self.visible = now;
        }
        // Spike 12: the threads something happened in, told about once each.
        let mut touched: BTreeSet<LogId> = by_log.keys().copied().collect();
        for (log, entries) in by_log {
            let Some(v) = core.view(&log) else { continue };
            let find = |id: &EntryId| v.messages.iter().find(|m| m.id == *id);
            for (id, body) in entries {
                let ch = hex(&log);
                match body {
                    Body::Message(_) => {
                        if let Some(m) = find(&id) {
                            if m.pending {
                                self.anchor_pending.insert(id, log);
                            }
                            out.push(Event::Message {
                                channel: ch,
                                message: message(core, &v, m),
                            });
                        }
                    }
                    Body::Edit(b) => {
                        if let Some(m) = find(&b.target) {
                            out.push(Event::Edited {
                                channel: ch,
                                message: message(core, &v, m),
                            });
                        }
                    }
                    Body::Delete(b) => {
                        if let Some(m) = find(&b.target) {
                            out.push(Event::Edited {
                                channel: ch,
                                message: message(core, &v, m),
                            });
                        }
                    }
                    Body::React(b) => {
                        if let Some(m) = find(&b.target) {
                            out.push(Event::Reaction {
                                channel: ch,
                                message: message(core, &v, m),
                            });
                        }
                    }
                    Body::ThreadOpen(_) => {
                        touched.insert(id);
                    }
                    Body::TaskSet(_) => {
                        let mut all = changes(core, &v).into_iter();
                        if let Some(change) = all.find(|c| c.id == hex(&id)) {
                            out.push(Event::TaskChange { thread: ch, change });
                        }
                    }
                    Body::ApprovalRequest(_) | Body::ApprovalResponse(_) => {
                        let req = match &body {
                            Body::ApprovalResponse(r) => r.request,
                            _ => id,
                        };
                        if let Some(r) = v.approvals.iter().find(|r| r.id == req) {
                            out.push(Event::Approval {
                                channel: ch,
                                approval: approval(core, r),
                            });
                        }
                    }
                    _ => {}
                }
            }
        }
        // A channel is no thread, so it has no `thread_info`.
        let touched = touched.iter().filter_map(|t| core.thread_info(t));
        out.extend(touched.map(|t| Event::Thread {
            thread: convert::thread(core, t),
        }));
        if keys_changed || !channels_changed.is_empty() {
            self.keys_came = Some(Instant::now());
            out.extend(self.unlocked());
            out.extend(self.keys_changes());
        }
        for e in out {
            self.emit(e);
        }
    }
}
