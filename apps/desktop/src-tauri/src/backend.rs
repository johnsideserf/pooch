//! The app's session over [`pooch_client`]: which communities are open,
//! which are hosted from this computer, and the event stream.
//!
//! This is the whole of the app's Rust logic, and it is deliberately
//! thin. Every method checks its input, calls one `pooch-client` method
//! (or two, to build a snapshot), and turns errors into [`UiError`]s.
//! Nothing here knows about logs, keys or sync; that is all in the core.
//!
//! - **Open communities** stay open while the app runs, so posts queued
//!   while offline go out by themselves, and every community's events
//!   reach the window (for unread dots and notifications).
//! - **Hosting** ("Host this community", design-decisions §3) runs a
//!   [`pooch_client::Host`] in the background while it's switched on. The
//!   hosting ladder (router, backup server, …) is the core's; the window
//!   shows its plain summary.
//! - **Events** from each community's stream go to a [`Sink`] as
//!   [`UiEvent`]s; the Tauri layer emits them to the window. If the window
//!   falls behind, it gets a `resync` and reloads.
//!
//! It takes no Tauri types, so tests drive it directly.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use pooch_client::{
    BannedPerson, ChannelInfo, CleanUp, Client, Community, CommunityInfo, ConnectionStatus,
    DeleteWindow, DeviceInfo, DeviceNews, DoctorFinding, Event, FileCheck, FileLimits, ForYou,
    HostReach, KeptFiles, LinksOff, MemberInfo, MemberPresence, MessagePage, MessageRef,
    ModLogEntry, NewCommunity, NewFile, NewMessage, OutboxEntry, PeopleLine, Picture, Review, Role,
    SearchPage, SearchQuery, StartedThread, TaskUpdate, ThreadInfo,
};
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;
use tokio::sync::broadcast::error::RecvError;

use crate::error::UiError;
use crate::files::{Asked, Attaching};
use crate::notices::{Notices, Place};
use crate::prefs::Prefs;
use crate::recovering::Recoveries;
use crate::tray::{Choice, Press};

/// How long to wait for another Pooch to let go of a community.
const LOCK_WAIT: Duration = Duration::from_secs(5);

/// The longest message the app sends, in characters.
pub const MAX_MESSAGE_CHARS: usize = 4000;
/// The longest community name, in characters.
pub const MAX_COMMUNITY_NAME: usize = 48;
/// The most messages one page may ask for.
pub const MAX_PAGE: usize = 200;
/// What this device is called in its own profile (never shown to others).
pub const DEVICE_NAME: &str = "desktop app";
/// Set to `1` to make new communities reachable from this computer only
/// (tests and demos: nothing asks the router to open ports).
pub const LOCAL_ONLY_ENV: &str = "POOCH_LOCAL_ONLY";

/// Something for the window.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum UiEvent {
    /// An event from a community's stream.
    Community {
        /// The community's ID.
        community: String,
        /// The event.
        /// (Boxed: some events are large; the JSON is the same.)
        event: Box<Event>,
    },
    /// Events were missed (the window fell behind): reload this community.
    Resync {
        /// The community's ID.
        community: String,
    },
    /// Hosting started, stopped or failed.
    Hosting {
        /// The community's ID.
        community: String,
        /// Where hosting stands.
        hosting: Hosting,
    },
    /// Someone closes the window while a message box holds files that
    /// weren't sent: ask them (spike 11).
    Closing,
    /// Someone closes the window, and has to be asked first: whether to keep
    /// running in the background or, where there is no tray, whether to take
    /// the community they host offline.
    AskClose {
        /// What is hosted here, by name. The window may not know of it: its
        /// own profile there can be open in another program.
        hosting: Vec<String>,
    },
    /// Someone clicked a notification: show what it was about (spike 13).
    Open {
        /// Where.
        place: Place,
    },
}

/// Where hosting a community from this computer stands.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hosting {
    /// This computer is serving the community right now.
    pub running: bool,
    /// Hosting was switched on and isn't up yet: asking the router and
    /// opening the ports can take 10 s.
    #[serde(default)]
    pub starting: bool,
    /// How people reach it (while running).
    pub reach: Option<HostReach>,
    /// Why it couldn't start, if it couldn't.
    pub problem: Option<UiError>,
}

impl Hosting {
    fn stopped() -> Hosting {
        Hosting {
            running: false,
            starting: false,
            reach: None,
            problem: None,
        }
    }

    fn starting() -> Hosting {
        Hosting {
            starting: true,
            ..Hosting::stopped()
        }
    }

    fn failed(e: UiError) -> Hosting {
        Hosting {
            problem: Some(e),
            ..Hosting::stopped()
        }
    }

    fn running(h: &pooch_client::Host) -> Hosting {
        Hosting {
            running: true,
            reach: Some(h.reach_info()),
            ..Hosting::stopped()
        }
    }
}

/// Hosting, plus who is connected.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostingStatus {
    /// Where hosting stands.
    pub hosting: Hosting,
    /// IDs of members connected to this computer right now.
    pub online: Vec<String>,
    /// Invite links still open.
    pub open_invites: usize,
    /// The limits on files (while running; spike 9).
    pub file_limits: Option<FileLimits>,
    /// Bytes files take on this computer.
    pub files_used: u64,
}

/// A file being attached, as the window sends it with a message.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttachedFile {
    /// Its handle, from `attach_start`.
    pub attach: String,
    /// Send the exact bytes, hidden details and all.
    #[serde(default)]
    pub keep_original: bool,
    /// A description of a picture.
    #[serde(default)]
    pub alt: Option<String>,
}

/// Where a file was saved.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Saved {
    /// The name it got.
    pub name: String,
    /// The folder it is in.
    pub folder: String,
}

impl Saved {
    /// For the file at `path`.
    pub(crate) fn at(path: &Path) -> Saved {
        let words = |s: Option<&std::ffi::OsStr>| {
            s.map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default()
        };
        Saved {
            name: words(path.file_name()),
            folder: words(path.parent().map(Path::as_os_str)),
        }
    }
}

/// Everything the window needs to show an open community.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snapshot {
    /// Which community.
    pub info: CommunityInfo,
    /// You.
    pub me: MemberInfo,
    /// Everyone.
    pub members: Vec<MemberInfo>,
    /// Channels and DMs you can see.
    pub channels: Vec<ChannelInfo>,
    /// The connection.
    pub connection: ConnectionStatus,
    /// Not connected, or still getting what was missed (spike 13). The
    /// event `caught_up` ends it.
    #[serde(default)]
    pub catching_up: bool,
}

/// A community just started on this computer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Created {
    /// The community, open.
    pub community: Snapshot,
    /// Hosting it.
    pub hosting: Hosting,
}

/// A new invite link, with its limits in plain numbers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Invite {
    /// The link to send.
    pub link: String,
    /// It works for this many days.
    pub days: u64,
    /// For this many people (`None`: any number).
    pub uses: Option<u32>,
    /// When it stops working (ms since 1970).
    pub expires_at: u64,
}

/// Where [`UiEvent`]s go.
pub type Sink = Arc<dyn Fn(UiEvent) + Send + Sync>;

/// The app's session.
pub struct Backend {
    pub(crate) client: Client,
    prefs: Prefs,
    local_only: bool,
    pub(crate) open: Mutex<HashMap<String, Arc<Community>>>,
    hosts: Mutex<HashMap<String, pooch_client::Host>>,
    /// Hosting switched on and not up yet.
    starting: std::sync::Mutex<HashSet<String>>,
    attaching: Arc<Attaching>,
    sink: Sink,
    closing: std::sync::Mutex<Closing>,
    notices: std::sync::Mutex<Notices>,
    /// Getting back in with a recovery code (spike 17).
    pub(crate) recovering: Recoveries,
}

/// What closing the window has to wait for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Closing {
    /// Nothing.
    Free,
    /// Files in a message box that weren't sent.
    Unsent,
    /// The window was told to ask, at that time, and hasn't said that it
    /// does.
    Asked(Instant),
}

/// A window that hasn't said for this long that it asks is taken to hang,
/// and the next press closes it. (Less, and a double click would do.)
const HANGS_AFTER: Duration = Duration::from_secs(2);

impl std::fmt::Debug for Backend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Backend")
            .field("data", &self.client.data_dir())
            .field("local_only", &self.local_only)
            .finish_non_exhaustive()
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

/// Tidies a pasted invite link: whitespace, and a link copied without its
/// `https://`.
pub fn tidy_link(link: &str) -> String {
    let l: String = link.split_whitespace().collect();
    if l.starts_with("pooch.chat/") {
        format!("https://{l}")
    } else {
        l
    }
}

impl Backend {
    /// A session over the data folder (`None`: `POOCH_DATA_DIR`, else the
    /// system's app-data folder). `local_only` makes new communities
    /// reachable from this computer only.
    pub fn new(data_dir: Option<&Path>, local_only: bool, sink: Sink) -> Result<Backend, UiError> {
        let client = Client::open(data_dir)?;
        let prefs = Prefs::new(client.data_dir());
        let attaching = Arc::new(Attaching::new(client.data_dir()));
        Ok(Backend {
            attaching,
            client,
            prefs,
            local_only,
            open: Mutex::new(HashMap::new()),
            hosts: Mutex::new(HashMap::new()),
            starting: std::sync::Mutex::default(),
            sink,
            closing: std::sync::Mutex::new(Closing::Free),
            notices: std::sync::Mutex::default(),
            recovering: Recoveries::new(),
        })
    }

    fn notices(&self) -> std::sync::MutexGuard<'_, Notices> {
        self.notices
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Remembers what a click on a new notification opens (spike 13);
    /// returns the notification's number, which is all the system gets.
    pub fn add_notice(&self, to: Place) -> i32 {
        self.notices().add(to)
    }

    /// Someone clicked notification `id`: tells the window where to go, if
    /// it is remembered.
    pub fn open_notice(&self, id: i32) {
        let place = self.notices().get(id);
        if let Some(place) = place {
            self.emit(UiEvent::Open { place });
        }
    }

    fn closing(&self) -> std::sync::MutexGuard<'_, Closing> {
        self.closing
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The window says whether a message box holds files that weren't
    /// sent (spike 11). It says so again when it shows the question.
    pub fn set_unsent(&self, unsent: bool) {
        *self.closing() = if unsent {
            Closing::Unsent
        } else {
            Closing::Free
        };
    }

    /// Someone wants to close the window. True: not yet, they are being
    /// asked. If the window didn't react to that the last time (it hangs),
    /// it closes.
    pub fn ask_before_closing(&self) -> bool {
        self.ask_with(false)
    }

    /// Someone closes the window, with its X or through the desktop (a
    /// tiling one has no X). `tray`: there is an icon in the tray to bring
    /// the window back. Without one, whoever hosts from here is asked, each
    /// time: a shortcut that closes windows would take the community offline
    /// without a word. Some desktops end a session with the same request to
    /// every window (KDE, Omarchy), and can't be told apart. So the window
    /// closes by itself if nobody answers (OnCloseDialog.svelte), and is
    /// closed if it doesn't react ([`crate::tray::close_if_ignored`]).
    pub fn press_x(&self, tray: bool) -> Press {
        let choice = if tray {
            crate::tray::choice(&self.prefs())
        } else if !self.hosted_now().is_empty() {
            Choice::Ask
        } else {
            Choice::Close
        };
        match choice {
            Choice::Keep => Press::Hide,
            _ if self.ask_with(choice == Choice::Ask) => Press::Asked,
            _ => Press::Close,
        }
    }

    /// Asks what has to be asked before closing: `choice`, whether to keep
    /// running at all; otherwise about files that weren't sent.
    fn ask_with(&self, choice: bool) -> bool {
        let mut closing = self.closing();
        let ask = match *closing {
            Closing::Asked(at) if at.elapsed() < HANGS_AFTER => return true,
            Closing::Asked(_) => false,
            Closing::Unsent => true,
            Closing::Free => choice,
        };
        if !ask {
            return false;
        }
        *closing = Closing::Asked(Instant::now());
        drop(closing);
        self.emit(if choice {
            let hosting = self.hosted_now();
            UiEvent::AskClose { hosting }
        } else {
            UiEvent::Closing
        });
        true
    }

    /// Whether the window was told at least `wait` ago to ask, and hasn't
    /// said that it does.
    pub fn ignores_the_question(&self, wait: Duration) -> bool {
        matches!(*self.closing(), Closing::Asked(at) if at.elapsed() >= wait)
    }

    /// The data folder.
    pub fn data_dir(&self) -> &Path {
        self.client.data_dir()
    }

    pub(crate) fn emit(&self, e: UiEvent) {
        (self.sink)(e);
    }

    /// The app's settings.
    pub fn prefs(&self) -> serde_json::Value {
        self.prefs.load()
    }

    /// Saves the app's settings.
    pub fn save_prefs(&self, value: &serde_json::Value) -> Result<(), UiError> {
        self.prefs.save(value)
    }

    /// Communities you're a member of on this computer.
    pub fn communities(&self) -> Result<Vec<CommunityInfo>, UiError> {
        Ok(self
            .client
            .communities()?
            .into_iter()
            .filter(|c| c.member_here)
            .collect())
    }

    fn info(&self, id: &str) -> Result<CommunityInfo, UiError> {
        self.client
            .communities()?
            .into_iter()
            .find(|c| c.id == id)
            .ok_or_else(UiError::not_open)
    }

    /// An open community, for what the window has no command for.
    pub async fn community(&self, id: &str) -> Result<Arc<Community>, UiError> {
        self.open
            .lock()
            .await
            .get(id)
            .cloned()
            .ok_or_else(UiError::not_open)
    }

    async fn snapshot(c: &Community) -> Result<Snapshot, UiError> {
        Ok(Snapshot {
            info: c.info().clone(),
            me: c.me().await?,
            members: c.members().await?,
            channels: c.channels().await?,
            connection: c.connection().await?,
            catching_up: c.is_catching_up().await?,
        })
    }

    /// Sends a community's events to the sink until it closes.
    fn forward(&self, id: &str, c: &Community) {
        let mut rx = c.subscribe();
        let sink = self.sink.clone();
        let community = id.to_string();
        tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(event) => sink(UiEvent::Community {
                        community: community.clone(),
                        event: Box::new(event),
                    }),
                    Err(RecvError::Lagged(_)) => sink(UiEvent::Resync {
                        community: community.clone(),
                    }),
                    Err(RecvError::Closed) => break,
                }
            }
        });
    }

    /// Opens a community (or returns it if it's open already). What's
    /// saved is readable at once; the connection comes up by itself.
    pub async fn open_community(&self, id: &str) -> Result<Snapshot, UiError> {
        // A window that was just closed may still be putting its things
        // away: that takes a moment, and isn't worth an error.
        let until = Instant::now() + LOCK_WAIT;
        loop {
            match self.open_once(id).await {
                Err(e) if e.code == "store.locked" && Instant::now() < until => {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                other => return other,
            }
        }
    }

    async fn open_once(&self, id: &str) -> Result<Snapshot, UiError> {
        let c = {
            let mut open = self.open.lock().await;
            if self.recovering.keeps_closed(id) {
                return Err(UiError::getting_back_in());
            }
            match open.get(id) {
                Some(c) => c.clone(),
                None => {
                    let info = self.info(id)?;
                    let c = Arc::new(self.client.open_community(Some(&info.id)).await?);
                    self.forward(&info.id, &c);
                    open.insert(info.id.clone(), c.clone());
                    c
                }
            }
        };
        Backend::snapshot(&c).await
    }

    /// Starts a community hosted on this computer, opens it, and starts
    /// hosting it, with your display name in it (`None`: your key name).
    /// If hosting can't start, the community is still made and open;
    /// `hosting.problem` says why.
    pub async fn create_community(
        &self,
        name: &str,
        history: bool,
        your_name: Option<&str>,
    ) -> Result<Created, UiError> {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > MAX_COMMUNITY_NAME {
            return Err(UiError::bad_name("community name", MAX_COMMUNITY_NAME));
        }
        let info = self.client.create_community(&NewCommunity {
            name: name.into(),
            history_for_new_members: history,
            retention_days: None,
            local_only: self.local_only,
            your_name: your_name.map(str::to_string),
        })?;
        let hosting = match self.start_hosting(&info.id).await {
            Ok(h) => h,
            Err(e) => Hosting::failed(e),
        };
        let community = self.open_community(&info.id).await?;
        Ok(Created { community, hosting })
    }

    /// Joins from an invite link with your display name (`None`: your key
    /// name) and opens the community. If it's one that is open here and that
    /// you were removed from, you come back to it as yourself.
    pub async fn join(&self, link: &str, your_name: Option<&str>) -> Result<Snapshot, UiError> {
        let link = tidy_link(link);
        if link.is_empty() {
            return Err(UiError::no_link());
        }
        // (A damaged link is refused by the join below, in plain words.)
        if let Ok(id) = Client::community_of_link(&link)
            && let Ok(c) = self.community(&id).await
        {
            if !matches!(c.connection().await?, ConnectionStatus::Ended { .. }) {
                // In already: perhaps the host has a new address.
                c.look_at(&link).await?;
            }
            // (Or put out meanwhile: then the invite itself counts.)
            return match c.connection().await? {
                ConnectionStatus::Ended { .. } => self.rejoin(&id, &link).await,
                _ => Backend::snapshot(&c).await,
            };
        }
        let c = self.client.join(&link, DEVICE_NAME, your_name).await?;
        self.take_in(c).await
    }

    /// Keeps a community that was just opened, and tells the window what
    /// happens in it from now on.
    pub(crate) async fn take_in(&self, c: Community) -> Result<Snapshot, UiError> {
        let c = Arc::new(c);
        let id = c.info().id.clone();
        self.forward(&id, &c);
        self.open.lock().await.insert(id, c.clone());
        Backend::snapshot(&c).await
    }

    /// Starts serving a community hosted on this computer (does nothing
    /// if it's running already, or on its way). It is said when that
    /// begins and when it is up, and then our own connection to it is made
    /// at once.
    pub async fn start_hosting(&self, id: &str) -> Result<Hosting, UiError> {
        let info = self.info(id)?;
        if !info.hosted_here {
            return Err(UiError::not_host());
        }
        {
            // (Not held while it starts: whoever asks about hosting
            // meanwhile gets an answer.)
            let hosts = self.hosts.lock().await;
            if let Some(h) = hosts.get(&info.id) {
                return Ok(Hosting::running(h));
            }
            if !self.starting().insert(info.id.clone()) {
                return Ok(Hosting::starting());
            }
        }
        self.say_hosting(&info.id, &Hosting::starting());
        let until = Instant::now() + LOCK_WAIT;
        let started = loop {
            match self.client.start_host(Some(&info.id)).await {
                Err(e) if e.code == "store.locked" && Instant::now() < until => {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                other => break other,
            }
        };
        let result = {
            let mut hosts = self.hosts.lock().await;
            self.starting().remove(&info.id);
            started.map(|h| {
                let hosting = Hosting::running(&h);
                hosts.insert(info.id.clone(), h);
                hosting
            })
        };
        match result {
            Ok(hosting) => {
                self.say_hosting(&info.id, &hosting);
                if let Ok(c) = self.community(&info.id).await {
                    let _ = c.connect_now().await;
                }
                Ok(hosting)
            }
            Err(e) => {
                let mut e = UiError::from(e);
                if e.code == "store.locked" {
                    e.message =
                        "Another Pooch program on this computer hosts this community.".into();
                    e.action = "If you started it yourself, all is well. To host here instead, close it first.".into();
                }
                self.say_hosting(&info.id, &Hosting::failed(e.clone()));
                Err(e)
            }
        }
    }

    /// The communities that this computer serves now, or is about to, by
    /// name.
    fn hosted_now(&self) -> Vec<String> {
        let mut ids = self.starting().clone();
        // (The list is in use only while hosting starts or stops. If it
        // stays so, whoever hosts here at all is asked.)
        let mut known = false;
        for _ in 0..20 {
            if let Ok(hosts) = self.hosts.try_lock() {
                ids.extend(hosts.keys().cloned());
                known = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        if known && ids.is_empty() {
            return Vec::new();
        }
        let all = self.client.communities().unwrap_or_default();
        let mut names: Vec<String> = all
            .into_iter()
            .filter(|c| ids.contains(&c.id) || (!known && c.hosted_here))
            .map(|c| c.name)
            .collect();
        if names.is_empty() && known {
            names.push("a community".into());
        }
        names
    }

    fn starting(&self) -> std::sync::MutexGuard<'_, HashSet<String>> {
        self.starting
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn say_hosting(&self, id: &str, hosting: &Hosting) {
        self.emit(UiEvent::Hosting {
            community: id.into(),
            hosting: hosting.clone(),
        });
    }

    /// Stops serving a community (everything is saved; members wait in
    /// their outboxes until it's back). One that is still starting goes on
    /// doing that.
    pub async fn stop_hosting(&self, id: &str) -> Result<Hosting, UiError> {
        if self.starting().contains(id) {
            return Ok(Hosting::starting());
        }
        let h = self.hosts.lock().await.remove(id);
        if let Some(h) = h {
            h.stop().await?;
        }
        self.say_hosting(id, &Hosting::stopped());
        Ok(Hosting::stopped())
    }

    /// Hosting, and who is connected (for the member list).
    pub async fn hosting_status(&self, id: &str) -> Result<HostingStatus, UiError> {
        let hosts = self.hosts.lock().await;
        let Some(h) = hosts.get(id) else {
            let hosting = if self.starting().contains(id) {
                Hosting::starting()
            } else {
                Hosting::stopped()
            };
            return Ok(HostingStatus {
                hosting,
                online: Vec::new(),
                open_invites: 0,
                file_limits: None,
                files_used: 0,
            });
        };
        let st = h.status().await?;
        Ok(HostingStatus {
            hosting: Hosting::running(h),
            online: st.online,
            open_invites: st.open_invites,
            file_limits: Some(st.file_limits),
            files_used: st.files_used,
        })
    }

    /// Changes the limits on files of a community hosted here (spike 9).
    pub async fn set_file_limits(&self, id: &str, limits: FileLimits) -> Result<(), UiError> {
        let hosts = self.hosts.lock().await;
        let h = hosts.get(id).ok_or_else(UiError::not_hosting)?;
        Ok(h.set_file_limits(limits).await?)
    }

    /// Changes the public address of a community hosted here.
    pub async fn set_public_address(&self, id: &str, address: Option<&str>) -> Result<(), UiError> {
        let hosts = self.hosts.lock().await;
        let h = hosts.get(id).ok_or_else(UiError::not_hosting)?;
        Ok(h.set_public_address(address).await?)
    }

    // ---- Files (spike 9) ----

    /// Starts attaching a file of `size` bytes, unless it is too big for
    /// this community. Returns its handle.
    pub async fn attach_start(&self, id: &str, name: &str, size: u64) -> Result<String, UiError> {
        self.community(id).await?.check_size(size).await?;
        self.attaching.start(name, size)
    }

    /// Takes the next slice of a file being attached.
    pub async fn attach_data(
        &self,
        attach: &str,
        offset: u64,
        bytes: Vec<u8>,
    ) -> Result<(), UiError> {
        let (all, attach) = (self.attaching.clone(), attach.to_string());
        tokio::task::spawn_blocking(move || all.add(&attach, offset, &bytes))
            .await
            .map_err(|_| UiError::attach_disk())?
    }

    /// What an attached file is, and what to say before it is sent. A
    /// picture's preview is kept for [`Backend::attach_preview`].
    pub async fn attach_check(&self, id: &str, attach: &str) -> Result<FileCheck, UiError> {
        let f = self.attaching.arrived(attach)?;
        let mut check = self
            .community(id)
            .await?
            .check_file(&f.path, &f.name)
            .await?;
        self.attaching.set_preview(attach, check.preview.take())?;
        Ok(check)
    }

    /// The preview of an attached picture (a small JPEG or PNG made here).
    pub fn attach_preview(&self, attach: &str) -> Result<Vec<u8>, UiError> {
        self.attaching.preview(attach)
    }

    /// Lets go of an attached file.
    pub fn attach_remove(&self, attach: &str) {
        self.attaching.remove(attach);
    }

    /// Posts a message with the attached files, which are let go once it
    /// is queued. If it fails, they stay attached.
    pub async fn post_files(
        &self,
        id: &str,
        channel: &str,
        msg: NewMessage,
        files: Vec<AttachedFile>,
    ) -> Result<OutboxEntry, UiError> {
        Backend::check_text(&msg.text)?;
        let ready = files
            .iter()
            .map(|f| {
                let a = self.attaching.arrived(&f.attach)?;
                Ok(NewFile {
                    path: a.path,
                    name: a.name,
                    keep_original: f.keep_original,
                    alt: f.alt.clone().filter(|a| !a.trim().is_empty()),
                })
            })
            .collect::<Result<Vec<_>, UiError>>()?;
        let e = self
            .community(id)
            .await?
            .post_files(channel, msg, ready)
            .await?;
        for f in &files {
            self.attaching.remove(&f.attach);
        }
        Ok(e)
    }

    /// A picture to show, for [`crate::files::answer`].
    pub async fn picture(&self, a: &Asked) -> Result<Picture, UiError> {
        Ok(self
            .community(&a.community)
            .await?
            .picture(&a.message, a.index, a.version)
            .await?)
    }

    /// Saves a file into `folder`, downloading it first if needed. Its
    /// progress shows on the event stream.
    pub async fn save_file(
        &self,
        id: &str,
        message: &MessageRef,
        index: usize,
        folder: &Path,
    ) -> Result<Saved, UiError> {
        let path = self
            .community(id)
            .await?
            .save_file(message, index, folder, |_| {})
            .await?;
        Ok(Saved::at(&path))
    }

    /// Stops a download; what has arrived is kept for next time.
    pub async fn stop_file(
        &self,
        id: &str,
        message: &MessageRef,
        index: usize,
    ) -> Result<(), UiError> {
        Ok(self.community(id).await?.stop_file(message, index).await?)
    }

    /// Lets an agent open files, or stops it.
    pub async fn set_agent_files(
        &self,
        id: &str,
        agent: &str,
        allowed: bool,
    ) -> Result<MemberInfo, UiError> {
        Ok(self
            .community(id)
            .await?
            .set_agent_files(agent, allowed)
            .await?)
    }

    /// Members, the owner first.
    pub async fn members(&self, id: &str) -> Result<Vec<MemberInfo>, UiError> {
        Ok(self.community(id).await?.members().await?)
    }

    /// Channels and DMs you can see.
    pub async fn channels(&self, id: &str) -> Result<Vec<ChannelInfo>, UiError> {
        Ok(self.community(id).await?.channels().await?)
    }

    /// A page of messages, oldest first (with your queued posts on the
    /// newest page).
    pub async fn messages(
        &self,
        id: &str,
        channel: &str,
        before: Option<&str>,
        limit: usize,
    ) -> Result<MessagePage, UiError> {
        let c = self.community(id).await?;
        Ok(c.messages(channel, before, limit.clamp(1, MAX_PAGE))
            .await?)
    }

    /// `limit` messages around `message`, or those after it (spike 11).
    pub async fn messages_near(
        &self,
        id: &str,
        channel: &str,
        message: &str,
        after: bool,
        limit: usize,
    ) -> Result<MessagePage, UiError> {
        let c = self.community(id).await?;
        let limit = limit.clamp(1, MAX_PAGE);
        Ok(if after {
            c.messages_after(channel, message, limit).await?
        } else {
            c.messages_around(channel, message, limit).await?
        })
    }

    /// Searches the messages on this device (spike 11).
    pub async fn search(&self, id: &str, query: &SearchQuery) -> Result<SearchPage, UiError> {
        Ok(self.community(id).await?.search(query).await?)
    }

    /// What is for you, newest first (spike 13).
    pub async fn for_you(&self, id: &str, limit: usize) -> Result<Vec<ForYou>, UiError> {
        Ok(self.community(id).await?.for_you(limit).await?)
    }

    /// Your devices there (spike 16).
    pub async fn my_devices(&self, id: &str) -> Result<Vec<DeviceInfo>, UiError> {
        Ok(self.community(id).await?.my_devices().await?)
    }

    /// What happened to them and you haven't answered (spike 16).
    pub async fn device_news(&self, id: &str) -> Result<DeviceNews, UiError> {
        Ok(self.community(id).await?.device_news().await?)
    }

    /// You know about these; answers with what is still open.
    pub async fn answer_device_news(&self, id: &str, until: u64) -> Result<DeviceNews, UiError> {
        Ok(self.community(id).await?.answer_device_news(until).await?)
    }

    /// The threads in a channel or DM (spike 12).
    pub async fn threads(&self, id: &str, channel: &str) -> Result<Vec<ThreadInfo>, UiError> {
        Ok(self.community(id).await?.threads(channel).await?)
    }

    /// Starts a thread on a message (spike 12).
    pub async fn start_thread(
        &self,
        id: &str,
        channel: &str,
        root: MessageRef,
        title: &str,
    ) -> Result<StartedThread, UiError> {
        let c = self.community(id).await?;
        Ok(c.start_thread(channel, root, title).await?)
    }

    /// Makes a thread a task, or changes its task (spike 12).
    pub async fn update_task(
        &self,
        id: &str,
        thread: &str,
        change: TaskUpdate,
    ) -> Result<OutboxEntry, UiError> {
        Ok(self
            .community(id)
            .await?
            .update_task(thread, change)
            .await?)
    }

    /// Who can read a channel, DM or thread (spike 12).
    pub async fn readers(&self, id: &str, channel: &str) -> Result<Vec<MemberInfo>, UiError> {
        Ok(self.community(id).await?.readers(channel).await?)
    }

    /// What the files kept on this device take, and may take (spike 11).
    pub async fn kept_files(&self, id: &str) -> Result<KeptFiles, UiError> {
        Ok(self.community(id).await?.kept_files().await?)
    }

    /// Changes how much they may take.
    pub async fn set_kept_limit(&self, id: &str, limit: u64) -> Result<KeptFiles, UiError> {
        Ok(self.community(id).await?.set_kept_limit(limit).await?)
    }

    /// Removes them; they can be downloaded again.
    pub async fn clear_files(&self, id: &str) -> Result<KeptFiles, UiError> {
        Ok(self.community(id).await?.clear_files().await?)
    }

    fn check_text(text: &str) -> Result<(), UiError> {
        let n = text.chars().count();
        if n > MAX_MESSAGE_CHARS {
            return Err(UiError::too_long(n, MAX_MESSAGE_CHARS));
        }
        Ok(())
    }

    /// Posts a message (maybe a reply, maybe with mentions).
    pub async fn post(
        &self,
        id: &str,
        channel: &str,
        msg: NewMessage,
    ) -> Result<OutboxEntry, UiError> {
        Backend::check_text(&msg.text)?;
        Ok(self.community(id).await?.post(channel, msg).await?)
    }

    /// Edits one of your messages.
    pub async fn edit(
        &self,
        id: &str,
        channel: &str,
        target: MessageRef,
        text: &str,
    ) -> Result<OutboxEntry, UiError> {
        Backend::check_text(text)?;
        Ok(self
            .community(id)
            .await?
            .edit(channel, target, text)
            .await?)
    }

    /// Deletes one of your messages, or as a moderator someone else's.
    pub async fn delete(
        &self,
        id: &str,
        channel: &str,
        target: MessageRef,
    ) -> Result<OutboxEntry, UiError> {
        Ok(self.community(id).await?.delete(channel, target).await?)
    }

    /// Adds or takes away a reaction.
    pub async fn react(
        &self,
        id: &str,
        channel: &str,
        target: MessageRef,
        emoji: &str,
        on: bool,
    ) -> Result<OutboxEntry, UiError> {
        Ok(self
            .community(id)
            .await?
            .react(channel, target, emoji, on)
            .await?)
    }

    /// Everything waiting in the outbox.
    pub async fn outbox(&self, id: &str) -> Result<Vec<OutboxEntry>, UiError> {
        Ok(self.community(id).await?.outbox().await?)
    }

    /// Tries a "not sent" item again.
    pub async fn retry(&self, id: &str, item: u64) -> Result<(), UiError> {
        Ok(self.community(id).await?.retry(item).await?)
    }

    /// Throws away an item that hasn't gone out.
    pub async fn discard(&self, id: &str, item: u64) -> Result<(), UiError> {
        Ok(self.community(id).await?.discard(item).await?)
    }

    /// Creates a channel (admins).
    pub async fn create_channel(
        &self,
        id: &str,
        name: &str,
        restricted: bool,
    ) -> Result<ChannelInfo, UiError> {
        Ok(self
            .community(id)
            .await?
            .create_channel(name.trim().trim_start_matches('#'), restricted)
            .await?)
    }

    /// Renames a channel (admins).
    pub async fn rename_channel(
        &self,
        id: &str,
        channel: &str,
        name: &str,
    ) -> Result<ChannelInfo, UiError> {
        Ok(self
            .community(id)
            .await?
            .rename_channel(channel, name.trim().trim_start_matches('#'))
            .await?)
    }

    /// Adds and removes people in a restricted channel (admins).
    pub async fn set_channel_members(
        &self,
        id: &str,
        channel: &str,
        add: &[String],
        remove: &[String],
    ) -> Result<ChannelInfo, UiError> {
        Ok(self
            .community(id)
            .await?
            .set_channel_members(channel, add, remove)
            .await?)
    }

    /// The DM with these people (opened if needed).
    pub async fn open_dm(&self, id: &str, people: &[String]) -> Result<ChannelInfo, UiError> {
        Ok(self.community(id).await?.open_dm(people).await?)
    }

    /// Sets your display name and avatar in a community.
    pub async fn set_profile(
        &self,
        id: &str,
        name: &str,
        avatar: Option<&str>,
    ) -> Result<MemberInfo, UiError> {
        Ok(self
            .community(id)
            .await?
            .set_profile(name, avatar.filter(|a| !a.is_empty()))
            .await?)
    }

    /// Sets or clears your private nickname for someone.
    pub async fn set_nickname(
        &self,
        id: &str,
        who: &str,
        nickname: Option<&str>,
    ) -> Result<MemberInfo, UiError> {
        Ok(self
            .community(id)
            .await?
            .set_nickname(who, nickname.filter(|n| !n.trim().is_empty()))
            .await?)
    }

    /// The safety number to compare with someone.
    pub async fn safety_number(&self, id: &str, who: &str) -> Result<String, UiError> {
        Ok(self.community(id).await?.safety_number(who).await?)
    }

    /// Remembers whether the numbers matched, or forgets it.
    pub async fn set_check(
        &self,
        id: &str,
        who: &str,
        matched: Option<bool>,
    ) -> Result<MemberInfo, UiError> {
        Ok(self.community(id).await?.set_check(who, matched).await?)
    }

    /// Who's around now.
    pub async fn presence(&self, id: &str) -> Result<Vec<MemberPresence>, UiError> {
        Ok(self.community(id).await?.presence().await?)
    }

    /// "Appear offline" in a community (remembered on this computer).
    pub async fn set_appear_offline(&self, id: &str, hidden: bool) -> Result<(), UiError> {
        Ok(self.community(id).await?.set_appear_offline(hidden).await?)
    }

    /// True if you appear offline in a community.
    pub async fn appears_offline(&self, id: &str) -> Result<bool, UiError> {
        Ok(self.community(id).await?.appears_offline().await?)
    }

    /// Idle (the window's inactivity timer) or back, in every open
    /// community.
    pub async fn set_idle(&self, idle: bool) -> Result<(), UiError> {
        let open: Vec<Arc<Community>> = self.open.lock().await.values().cloned().collect();
        for c in open {
            c.set_idle(idle).await?;
        }
        Ok(())
    }

    /// Sets or clears a channel's topic (admins).
    pub async fn set_topic(
        &self,
        id: &str,
        channel: &str,
        topic: &str,
    ) -> Result<ChannelInfo, UiError> {
        Ok(self.community(id).await?.set_topic(channel, topic).await?)
    }

    /// Restricts a channel to these people and you (`Some`), or opens it
    /// to everyone (`None`) (admins).
    pub async fn set_restricted(
        &self,
        id: &str,
        channel: &str,
        people: Option<&[String]>,
    ) -> Result<ChannelInfo, UiError> {
        let c = self.community(id).await?;
        Ok(match people {
            Some(p) => c.restrict_channel(channel, p).await?,
            None => c.open_channel(channel).await?,
        })
    }

    /// Pauses or resumes one of your agents.
    pub async fn pause_agent(
        &self,
        id: &str,
        agent: &str,
        paused: bool,
    ) -> Result<MemberInfo, UiError> {
        Ok(self.community(id).await?.pause_agent(agent, paused).await?)
    }

    /// Mutes or unmutes an agent (admins).
    pub async fn mute_agent(
        &self,
        id: &str,
        agent: &str,
        muted: bool,
    ) -> Result<MemberInfo, UiError> {
        Ok(self.community(id).await?.mute_agent(agent, muted).await?)
    }

    /// Approves or denies an agent's request.
    pub async fn answer_approval(
        &self,
        id: &str,
        channel: &str,
        request: &str,
        approve: bool,
    ) -> Result<OutboxEntry, UiError> {
        Ok(self
            .community(id)
            .await?
            .answer_approval(channel, request, approve)
            .await?)
    }

    // ---- Moderation (spike 10) ----

    /// Removes someone. `links_off`: also turns off every open invite link.
    pub async fn remove_member(
        &self,
        id: &str,
        who: &str,
        links_off: bool,
    ) -> Result<MemberInfo, UiError> {
        let c = self.community(id).await?;
        Ok(c.remove_member(who, links_off).await?)
    }

    /// Bans someone. `delete`: also deletes their messages that far back,
    /// in the background.
    pub async fn ban_member(
        &self,
        id: &str,
        who: &str,
        delete: Option<DeleteWindow>,
        links_off: bool,
    ) -> Result<MemberInfo, UiError> {
        let c = self.community(id).await?;
        Ok(c.ban_member(who, delete, links_off).await?)
    }

    /// Lifts a ban.
    pub async fn unban_member(&self, id: &str, who: &str) -> Result<MemberInfo, UiError> {
        Ok(self.community(id).await?.unban_member(who).await?)
    }

    /// Makes someone a member, a moderator or an admin.
    pub async fn set_role(&self, id: &str, who: &str, role: Role) -> Result<MemberInfo, UiError> {
        Ok(self.community(id).await?.set_role(who, role).await?)
    }

    /// Who is banned (moderators and up).
    pub async fn banned(&self, id: &str) -> Result<Vec<BannedPerson>, UiError> {
        Ok(self.community(id).await?.banned().await?)
    }

    /// What waits for the owner.
    pub async fn reviews(&self, id: &str) -> Result<Vec<Review>, UiError> {
        Ok(self.community(id).await?.reviews().await?)
    }

    /// The owner upholds a removal or ban, or dismisses it.
    pub async fn decide_review(
        &self,
        id: &str,
        who: &str,
        uphold: bool,
    ) -> Result<MemberInfo, UiError> {
        Ok(self.community(id).await?.decide_review(who, uphold).await?)
    }

    /// What happened to people in a channel, for the quiet lines between
    /// the messages.
    pub async fn people_lines(&self, id: &str, channel: &str) -> Result<Vec<PeopleLine>, UiError> {
        Ok(self.community(id).await?.people_lines(channel).await?)
    }

    /// The moderation log, newest first (moderators and up).
    pub async fn moderation_log(&self, id: &str) -> Result<Vec<ModLogEntry>, UiError> {
        Ok(self.community(id).await?.moderation_log().await?)
    }

    /// Turns off every open invite link (moderators and up).
    pub async fn turn_off_links(&self, id: &str) -> Result<(), UiError> {
        Ok(self.community(id).await?.turn_off_links().await?)
    }

    /// Where turning off the links stands.
    pub async fn links_off(&self, id: &str) -> Result<LinksOff, UiError> {
        Ok(self.community(id).await?.links_off().await?)
    }

    /// Banned people whose messages are being deleted.
    pub async fn clean_ups(&self, id: &str) -> Result<Vec<CleanUp>, UiError> {
        Ok(self.community(id).await?.clean_ups().await?)
    }

    /// Stops deleting someone's messages.
    pub async fn stop_clean_up(&self, id: &str, who: &str) -> Result<(), UiError> {
        Ok(self.community(id).await?.stop_clean_up(who).await?)
    }

    /// Removed or banned: asks once whether that still stands. The answer
    /// comes as a connection event.
    pub async fn check_again(&self, id: &str) -> Result<(), UiError> {
        Ok(self.community(id).await?.check_again().await?)
    }

    /// Comes back to a community with a new invite after a removal.
    pub async fn rejoin(&self, id: &str, link: &str) -> Result<Snapshot, UiError> {
        let link = tidy_link(link);
        if link.is_empty() {
            return Err(UiError::no_link());
        }
        let c = self.community(id).await?;
        c.rejoin(&link).await?;
        Backend::snapshot(&c).await
    }

    /// A new invite link. A community hosted here makes it straight away;
    /// otherwise the community's server is asked (needs a connection).
    pub async fn create_invite(
        &self,
        id: &str,
        days: u64,
        uses: Option<u32>,
    ) -> Result<Invite, UiError> {
        let days = days.clamp(1, 30);
        let uses = uses.filter(|u| *u > 0);
        let from_host = {
            let hosts = self.hosts.lock().await;
            match hosts.get(id) {
                Some(h) => Some(h.create_invite(days, uses).await?),
                None => None,
            }
        };
        let link = match from_host {
            Some(l) => l,
            None => self.community(id).await?.create_invite(days, uses).await?,
        };
        Ok(Invite {
            link,
            days,
            uses,
            expires_at: now_ms().saturating_add(days * 86_400_000),
        })
    }

    /// Works offline (or back online).
    pub async fn set_offline(&self, id: &str, offline: bool) -> Result<(), UiError> {
        Ok(self.community(id).await?.set_offline(offline).await?)
    }

    /// The connection.
    pub async fn connection(&self, id: &str) -> Result<ConnectionStatus, UiError> {
        Ok(self.community(id).await?.connection().await?)
    }

    /// The doctor's checks on this computer; `fix` repairs what it
    /// safely can.
    pub async fn doctor(&self, fix: bool) -> Result<Vec<DoctorFinding>, UiError> {
        Ok(if fix {
            self.client.doctor_fix().await?
        } else {
            self.client.doctor().await?
        })
    }

    /// Closes everything: open communities get a few seconds to send
    /// what's in flight, then hosting stops. Everything is saved either
    /// way.
    pub async fn shutdown(&self) {
        self.recovering.stop(Duration::from_secs(6)).await;
        // One that is still starting has to be up before it can be stopped.
        let until = tokio::time::Instant::now() + Duration::from_secs(12);
        while !self.starting().is_empty() && tokio::time::Instant::now() < until {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let open: Vec<Arc<Community>> = self.open.lock().await.drain().map(|(_, c)| c).collect();
        for c in open {
            if let Ok(c) = Arc::try_unwrap(c) {
                let _ = tokio::time::timeout(Duration::from_secs(6), c.close()).await;
            }
        }
        let hosts: Vec<pooch_client::Host> =
            self.hosts.lock().await.drain().map(|(_, h)| h).collect();
        for h in hosts {
            let _ = tokio::time::timeout(Duration::from_secs(5), h.stop()).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_are_tidied() {
        assert_eq!(
            tidy_link("  https://pooch.chat/i#abc\n def "),
            "https://pooch.chat/i#abcdef"
        );
        assert_eq!(tidy_link("pooch.chat/i#abc"), "https://pooch.chat/i#abc");
        assert_eq!(tidy_link("   "), "");
    }
}
