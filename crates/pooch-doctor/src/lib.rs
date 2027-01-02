//! # pooch-doctor
//!
//! `pooch doctor` in two halves (protocol-outline §2 rule 6):
//!
//! - `pooch-core` **gathers** facts ([`Facts`]): the data folder, keys,
//!   stored entries, whether the server answers, the router's port
//!   mapping, the clock;
//! - this crate **diagnoses** them ([`diagnose`]) into [`Finding`]s, each a
//!   stable code, a plain sentence, and at most one thing to do, and
//!   [`render`]s them.
//!
//! Diagnosis is a pure function, so every failure can be simulated and
//! its wording checked in tests. Words to avoid in messages: NAT, UPnP,
//! port, relay, CBOR, entry, hash, key file. Those go in `--verbose`
//! details only.

use std::fmt::Write as _;

/// How serious a finding is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    /// All good.
    Ok,
    /// Worth knowing; nothing is broken.
    Note,
    /// Something doesn't work.
    Problem,
}

/// What kind of thing a finding's action asks for (spike 7), so an app
/// can phrase it in its own terms (a button, "the + on the left") while
/// the command line keeps [`Finding::action`]'s words.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ActionKind {
    /// Nothing to do.
    #[default]
    None,
    /// The doctor's safe repair can fix it (`pooch doctor --fix`).
    RunFix,
    /// Start a community or join one.
    StartOrJoin,
    /// The data folder isn't writable: check its owner and the disk.
    CheckDataFolder,
    /// Restore the folder from a backup, or join the community again.
    RestoreOrRejoin,
    /// Link this device again from another of yours, or restore a backup.
    RelinkDevice,
    /// Turn on automatic date and time.
    SetClock,
    /// Check you're online and the host's computer is on and running.
    CheckHostOnline,
    /// The community was started in test mode; start one without it.
    LeaveTestMode,
    /// It should work; if someone can't join, they run the doctor.
    AskJoinerToCheck,
    /// Ask a member with a server to run a backup server.
    UseBackupServer,
    /// Open the ports by hand: in the router, or in this computer's
    /// firewall.
    OpenPorts,
    /// Ask the internet provider for a public address.
    AskProvider,
    /// Turn on UPnP in the router, or use a backup server.
    EnableRouterMapping,
    /// It repairs itself.
    SelfRepairs,
    /// Delete messages with large files, or allow more storage (spike 9).
    MakeRoomForFiles,
}

/// One finding.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Finding {
    /// Stable code.
    pub code: &'static str,
    /// Severity.
    pub level: Level,
    /// One plain sentence.
    pub message: String,
    /// The one thing to do, if anything, in command-line words.
    pub action: Option<String>,
    /// What kind of action that is (for apps).
    pub action_kind: ActionKind,
    /// Technical detail for `--verbose`.
    pub detail: Vec<String>,
}

fn f(code: &'static str, level: Level, message: impl Into<String>) -> Finding {
    Finding {
        code,
        level,
        message: message.into(),
        action: None,
        action_kind: ActionKind::None,
        detail: Vec::new(),
    }
}

impl Finding {
    fn act(mut self, kind: ActionKind, a: impl Into<String>) -> Finding {
        self.action = Some(a.into());
        self.action_kind = kind;
        self
    }

    fn det(mut self, d: impl Into<String>) -> Finding {
        self.detail.push(d.into());
        self
    }
}

/// A key file's state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KeyState {
    /// Present and only readable by you.
    Private,
    /// Present; others can read it (Unix mode).
    Exposed(u32),
    /// Was readable by others (this Unix mode); `--fix` made it private.
    Fixed(u32),
    /// Present; this system can't check who can read it (Windows).
    NotChecked,
    /// Missing.
    Missing,
}

/// The stored entries' state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LogState {
    /// Intact.
    Intact {
        /// How many records.
        records: usize,
    },
    /// The end was cut short (a crash while saving).
    TornTail {
        /// Records still good.
        records: usize,
        /// Bytes after them.
        dropped_bytes: u64,
        /// Why the first bad record failed.
        reason: String,
    },
    /// Could not be read.
    Unreadable(String),
}

/// Can this profile reach its server?
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ServerCheck {
    /// Not tried (`--offline`, or this is the host).
    NotTried,
    /// The server answered.
    Answered,
    /// No answer.
    NoAnswer {
        /// What was tried.
        tried: String,
    },
}

/// One profile's facts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProfileFacts {
    /// "host", "you", or "agent NAME".
    pub label: String,
    /// The folder.
    pub dir: String,
    /// Made by an older version, whose folders this one can't read.
    pub old: bool,
    /// Settings file readable.
    pub config_ok: bool,
    /// Key files.
    pub keys: Vec<(String, KeyState)>,
    /// Stored entries.
    pub log: LogState,
    /// Another Pooch program is using it right now.
    pub in_use: bool,
    /// Server reachability.
    pub server: ServerCheck,
    /// A host's storage for files: bytes used, bytes allowed (spike 9).
    pub files: Option<(u64, u64)>,
    /// A host whose folder was put back to an earlier state and that lacks
    /// some of its history since (spike 17).
    pub put_back: bool,
}

/// One community.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommunityFacts {
    /// Its name.
    pub name: String,
    /// Its ID (hex).
    pub id: String,
    /// Profiles on this computer.
    pub profiles: Vec<ProfileFacts>,
}

/// `ufw`, a firewall that many Linux desktops come with.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Ufw {
    /// Not installed.
    #[default]
    Absent,
    /// Installed and switched off.
    Off,
    /// Switched on. What it lets in only root may see.
    On,
    /// Installed, and its settings can't be read.
    Unknown,
}

/// What a host's computer has to let in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ports {
    /// The relay's.
    pub tcp: u16,
    /// The connections'.
    pub udp: u16,
    /// Whether `ufw` is in front of them.
    pub ufw: Ufw,
    /// What to type to let them through it.
    pub lines: Vec<String>,
}

/// The host's reachability, as the ladder saw it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReachFacts {
    /// Bound to this computer only.
    Loopback,
    /// This computer has a public address.
    PublicIp(String),
    /// The host opened the ports by hand and entered this address.
    Entered(String),
    /// The router forwarded the ports.
    Mapped {
        /// The public address.
        external: String,
        /// The relay port too.
        relay_mapped: bool,
    },
    /// Mapped, but behind another NAT.
    DoubleNat(String),
    /// Using a backup relay.
    BackupRelay(String),
    /// No router answered, or mapping was refused.
    LanOnly,
}

/// Port mapping details.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MappingFacts {
    /// Tried at all.
    pub tried: bool,
    /// Protocols that answered: UPnP, NAT-PMP, PCP.
    pub protocols: Option<(bool, bool, bool)>,
    /// External address of the UDP mapping.
    pub udp: Option<String>,
    /// External address of the TCP mapping.
    pub tcp: Option<String>,
}

impl MappingFacts {
    /// Something in the network answered at all.
    fn answered(&self) -> bool {
        let said = self.protocols.is_some_and(|(u, n, p)| u || n || p);
        said || self.udp.is_some() || self.tcp.is_some()
    }
}

/// Everything the doctor looks at.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Facts {
    /// Pooch version.
    pub version: String,
    /// The data folder.
    pub data_dir: String,
    /// How it was chosen ("--data-dir", "POOCH_DATA_DIR", "standard").
    pub data_dir_source: String,
    /// The folder exists.
    pub data_dir_exists: bool,
    /// Pooch can write to it.
    pub data_dir_writable: bool,
    /// Communities.
    pub communities: Vec<CommunityFacts>,
    /// The folder of joins that haven't ended, and its files. They hold the
    /// new identity's keys and recovery code (spike 17).
    pub joining: (String, Vec<(String, KeyState)>),
    /// This computer's clock (ms since 1970).
    pub now_ms: u64,
    /// The newest timestamp among stored messages from others (ms).
    pub newest_seen_ms: Option<u64>,
    /// Host reachability, if this computer hosts.
    pub reach: Option<ReachFacts>,
    /// Port mapping details, if this computer hosts.
    pub mapping: Option<MappingFacts>,
    /// The ports people come in by, if this computer hosts for others.
    pub ports: Option<Ports>,
    /// `--tunnel` was asked for.
    pub tunnel_requested: bool,
    /// An invite link to show, if one was made.
    pub invite_link: Option<String>,
}

const FIVE_MIN: u64 = 5 * 60 * 1000;
/// Whose secrets the files of [`Facts::joining`] are.
const JOINING: &str = "a community you haven't finished joining";
/// 2025-01-01 in ms: a clock before this is certainly wrong.
const SANE_EPOCH_MS: u64 = 1_735_689_600_000;

/// Turns facts into findings, worst first within each area.
pub fn diagnose(facts: &Facts) -> Vec<Finding> {
    let mut out = Vec::new();
    out.push(
        f(
            "version",
            Level::Ok,
            format!("This is Pooch {}.", facts.version),
        )
        .det(format!("data folder chosen by {}", facts.data_dir_source)),
    );

    // The data folder.
    if !facts.data_dir_exists {
        out.push(
            f(
                "data.missing",
                Level::Note,
                "Pooch hasn't saved anything on this computer yet.",
            )
            .act(
                ActionKind::StartOrJoin,
                "Start a community with `pooch host`, or join one with `pooch join <link>`.",
            )
            .det(format!("data folder: {}", facts.data_dir)),
        );
    } else if !facts.data_dir_writable {
        out.push(
            f(
                "data.read_only",
                Level::Problem,
                "Pooch can't save changes in its data folder.",
            )
            .act(
                ActionKind::CheckDataFolder,
                format!(
                    "Make sure you own {} and the disk isn't full or read-only.",
                    facts.data_dir
                ),
            ),
        );
    } else {
        out.push(
            f("data.ok", Level::Ok, "Pooch's data folder is fine.")
                .det(format!("data folder: {}", facts.data_dir)),
        );
    }
    if facts.data_dir_exists && facts.communities.is_empty() {
        out.push(
            f(
                "community.none",
                Level::Note,
                "You're not in any community on this computer yet.",
            )
            .act(
                ActionKind::StartOrJoin,
                "Start one with `pooch host`, or join one with `pooch join <link>`.",
            ),
        );
    }

    for c in &facts.communities {
        if let Some(p) = c.profiles.iter().find(|p| p.old) {
            // Nothing else about it can be told, or matters.
            out.push(
                f(
                    "profile.old",
                    Level::Problem,
                    format!(
                        "{} was made by an older test version of Pooch. This version can't open it.",
                        c.name
                    ),
                )
                .act(
                    ActionKind::StartOrJoin,
                    "If you host it, start a new community and invite everybody again. If not, ask its host for a new invite link. Nothing in the old folder was changed.",
                )
                .det(format!("folder: {}", p.dir)),
            );
            continue;
        }
        for p in &c.profiles {
            profile_findings(c, p, &mut out);
        }
    }
    let from = out.len();
    let (dir, keys) = &facts.joining;
    key_findings(JOINING, dir, keys, from, &mut out);

    // The clock.
    if facts.now_ms < SANE_EPOCH_MS {
        out.push(
            f(
                "clock.wrong",
                Level::Problem,
                "This computer's clock is set years in the past.",
            )
            .act(
                ActionKind::SetClock,
                "Turn on automatic date and time in your system settings.",
            ),
        );
    } else if let Some(newest) = facts.newest_seen_ms
        && newest > facts.now_ms + FIVE_MIN
    {
        let mins = (newest - facts.now_ms) / 60_000;
        out.push(
            f(
                "clock.behind",
                Level::Note,
                format!(
                    "This computer's clock seems about {mins} minutes behind other members'. Message times may look odd; nothing else is affected."
                ),
            )
            .act(
                ActionKind::SetClock,
                "Turn on automatic date and time in your system settings.",
            ),
        );
    } else {
        out.push(f("clock.ok", Level::Ok, "The clock looks right."));
    }

    // Hosting.
    if let Some(r) = &facts.reach {
        reach_findings(r, facts.mapping.as_ref(), facts.tunnel_requested, &mut out);
    }
    if let Some(p) = &facts.ports {
        port_findings(p, &mut out);
    }
    if let Some(link) = &facts.invite_link {
        out.push(f(
            "invite.link",
            Level::Ok,
            format!("A fresh invite link (works for 7 days): {link}"),
        ));
    }
    out
}

/// Adds what is wrong with one key file to this profile's findings
/// (`out[from..]`). Several files with the same trouble are one finding,
/// with each file in its details: there is one thing to do about them.
fn add_key(out: &mut Vec<Finding>, from: usize, new: Finding) {
    match out[from..].iter_mut().find(|o| o.code == new.code) {
        Some(old) => old.detail.extend(new.detail),
        None => out.push(new),
    }
}

/// Who can read the secrets in the folder `dir`: one finding per kind of
/// trouble, among `out[from..]`.
fn key_findings(
    whose: &str,
    dir: &str,
    keys: &[(String, KeyState)],
    from: usize,
    out: &mut Vec<Finding>,
) {
    for (name, state) in keys {
        let found = match state {
            KeyState::Missing => f(
                "keys.missing",
                Level::Problem,
                format!("The secret that proves who you are ({whose}) is missing."),
            )
            .act(ActionKind::RelinkDevice, "Link this device again with `pooch device add` on another device, or restore a backup.")
            .det(format!("{dir}/{name}")),
            KeyState::Exposed(mode) => f(
                "keys.exposed",
                Level::Problem,
                format!("Other people using this computer could read your secret for {whose}."),
            )
            .act(ActionKind::RunFix, "Run `pooch doctor --fix` to make it private.")
            .det(format!("{dir}/{name} has mode {mode:o}")),
            KeyState::Fixed(mode) => f(
                "keys.fixed",
                Level::Ok,
                format!("Fixed: your secret for {whose} was readable by others; now it's private."),
            )
            .det(format!("{dir}/{name} was mode {mode:o}, now 600")),
            KeyState::NotChecked => f(
                "keys.not_checked",
                Level::Note,
                format!("Your secrets for {whose} are in your personal folder; this system doesn't let Pooch double-check who else can read them."),
            )
            .det(format!("{dir}/{name}")),
            KeyState::Private => continue,
        };
        add_key(out, from, found);
    }
    if keys.iter().all(|(_, s)| *s == KeyState::Private) && !keys.is_empty() {
        out.push(
            f(
                "keys.ok",
                Level::Ok,
                format!("Your secrets for {whose} are private."),
            )
            .det(format!("folder: {dir}")),
        );
    }
}

fn profile_findings(c: &CommunityFacts, p: &ProfileFacts, out: &mut Vec<Finding>) {
    let whose = format!("{} in {}", p.label, c.name);
    if !p.config_ok {
        out.push(
            f(
                "profile.settings",
                Level::Problem,
                format!("The settings for {whose} are damaged."),
            )
            .act(
                ActionKind::RestoreOrRejoin,
                "Restore the folder from a backup, or join the community again.",
            )
            .det(format!("folder: {}", p.dir)),
        );
    }
    let from = out.len();
    key_findings(&whose, &p.dir, &p.keys, from, out);
    match &p.log {
        LogState::Intact { records } => out.push(
            f(
                "store.ok",
                Level::Ok,
                format!("Saved messages for {whose} are intact."),
            )
            .det(format!("{records} records")),
        ),
        LogState::TornTail {
            records,
            dropped_bytes,
            reason,
        } => out.push(
            f(
                "store.torn",
                Level::Note,
                format!(
                    "The last change saved for {whose} was cut off, probably by a crash. Pooch will drop it and fetch it again from the community."
                ),
            )
            .act(
                ActionKind::SelfRepairs,
                "Nothing to do: it repairs itself next time Pooch opens this community.",
            )
            .det(format!(
                "{records} good records, {dropped_bytes} bytes after them ({reason})"
            )),
        ),
        LogState::Unreadable(why) => out.push(
            f(
                "store.unreadable",
                Level::Problem,
                format!("Pooch can't read the saved messages for {whose}."),
            )
            .act(
                ActionKind::RestoreOrRejoin,
                "Restore the folder from a backup, or join the community again.",
            )
            .det(why.clone()),
        ),
    }
    if let Some((used, max)) = p.files {
        storage_findings(c, used, max, out);
    }
    if p.put_back {
        // No action: what somebody still has comes by itself, and nothing
        // brings back the rest.
        out.push(f(
            "host.put_back",
            Level::Problem,
            format!(
                "The server of {} was put back to an earlier state, and some of its history is still missing. Until that is back, removing devices and using recovery codes isn't fully checked, and messages aren't confirmed. It comes from members' devices when they connect; what none of them has stays missing.",
                c.name
            ),
        ));
    }
    if p.in_use {
        out.push(f(
            "profile.in_use",
            Level::Note,
            format!("Pooch is running for {whose} right now, so some checks were skipped."),
        ));
    }
    match &p.server {
        ServerCheck::NotTried => {}
        ServerCheck::Answered => out.push(f(
            "server.ok",
            Level::Ok,
            format!("The community answers ({whose})."),
        )),
        ServerCheck::NoAnswer { tried } => out.push(
            f(
                "server.no_answer",
                Level::Problem,
                format!("Can't reach the community's server ({whose})."),
            )
            .act(
                ActionKind::CheckHostOnline,
                "Check that the host's computer is on and running Pooch, and that you're online. If both are so, a firewall on the host's computer may keep you out, or it has a new address: ask for a new invite link and run `pooch join` with it.",
            )
            .det(format!("tried {tried}")),
        ),
    }
}

/// Bytes as `1.4 GB` (rounded down), or in MB below one.
fn gb(bytes: u64) -> String {
    let mb = bytes / (1024 * 1024);
    if mb < 1024 {
        return format!("{mb} MB");
    }
    match (mb / 1024, mb % 1024 * 10 / 1024) {
        (whole, 0) => format!("{whole} GB"),
        (whole, tenth) => format!("{whole}.{tenth} GB"),
    }
}

/// How full the storage for files is: a note from 80%, a problem from 95%
/// (larger files are being refused, or soon will be).
fn storage_findings(c: &CommunityFacts, used: u64, max: u64, out: &mut Vec<Finding>) {
    let percent = u128::from(used) * 100 / u128::from(max.max(1));
    let how = format!("{} of {}", gb(used), gb(max));
    let detail = format!("{used} of {max} bytes set aside for files");
    let finding = match percent {
        0..80 => f(
            "files.ok",
            Level::Ok,
            format!("There's room for files in {} ({how} used).", c.name),
        ),
        80..95 => f(
            "files.nearly_full",
            Level::Note,
            format!("Storage for files in {} is nearly full ({how}).", c.name),
        ),
        _ => f(
            "files.full",
            Level::Problem,
            format!(
                "Storage for files in {} is full ({how}), so people can't send more files.",
                c.name
            ),
        ),
    };
    let finding = if finding.level == Level::Ok {
        finding
    } else {
        finding.act(
            ActionKind::MakeRoomForFiles,
            "Delete messages with large files, or start with more room: `pooch host --max-storage <GB>`.",
        )
    };
    out.push(finding.det(detail));
}

/// The ports a host needs, and what may be in front of them on this very
/// computer. Nobody but root can see whether they are open.
fn port_findings(p: &Ports, out: &mut Vec<Finding>) {
    let ports = format!("{} (TCP) and {} (UDP)", p.tcp, p.udp);
    out.push(match p.ufw {
        Ufw::On | Ufw::Unknown => f(
            "firewall.ufw",
            Level::Note,
            format!(
                "This computer's firewall (ufw) {}. It keeps people out unless it lets in {ports}. Pooch can't see whether it does.",
                if p.ufw == Ufw::On { "is on" } else { "may be on" }
            ),
        )
        .act(
            ActionKind::OpenPorts,
            format!("If people can't connect, type:\n         {}", p.lines.join("\n         ")),
        ),
        Ufw::Off | Ufw::Absent => f(
            "firewall.ports",
            Level::Ok,
            format!(
                "People come in by {ports}. If they can't, a firewall on this computer may be in the way."
            ),
        ),
    });
}

fn reach_findings(
    r: &ReachFacts,
    mapping: Option<&MappingFacts>,
    tunnel: bool,
    out: &mut Vec<Finding>,
) {
    let mut details = Vec::new();
    if let Some(m) = mapping {
        if !m.tried {
            details.push("router port mapping: not tried".to_string());
        } else {
            match m.protocols {
                Some((u, p, c)) => {
                    details.push(format!("router answered: UPnP {u}, NAT-PMP {p}, PCP {c}"));
                }
                None => details.push("router port mapping: no answer".to_string()),
            }
            details.push(format!(
                "UDP (connections): {}",
                m.udp.as_deref().unwrap_or("not mapped")
            ));
            details.push(format!(
                "TCP (relay): {}",
                m.tcp.as_deref().unwrap_or("not mapped")
            ));
        }
    }
    let honest =
        "Pooch can't test this from outside without asking another company's server, so it hasn't.";
    let finding = match r {
        ReachFacts::Loopback => f(
            "reach.local_test",
            Level::Note,
            "This community only accepts connections from this computer (test mode).",
        )
        .act(
            ActionKind::LeaveTestMode,
            "Run `pooch host` without --local to let others join.",
        ),
        ReachFacts::Entered(ip) => f(
            "reach.entered",
            Level::Note,
            format!("Invite links lead to {ip}, the public address you entered. Pooch can't check whether it is still yours and your router lets people in."),
        )
        .act(
            ActionKind::OpenPorts,
            "If people outside can't connect, look in your router's settings: its internet address must be this one, and both ports below must lead to this computer.",
        ),
        ReachFacts::PublicIp(ip) => f(
            "reach.public",
            Level::Ok,
            format!("People can reach you directly at {ip}. {honest}"),
        )
        .act(
            ActionKind::AskJoinerToCheck,
            "If someone can't join, ask them to run `pooch doctor`.",
        ),
        ReachFacts::Mapped {
            external,
            relay_mapped: true,
        } => f(
            "reach.mapped",
            Level::Ok,
            format!("Your router let Pooch in automatically, so people should reach you at {external}. {honest}"),
        )
        .act(
            ActionKind::AskJoinerToCheck,
            "If someone can't join, ask them to run `pooch doctor`.",
        ),
        ReachFacts::Mapped { external, .. } => f(
            "reach.mapped_partly",
            Level::Note,
            format!("Your router let in direct connections at {external}, but not the fallback route some networks need."),
        )
        .act(
            ActionKind::OpenPorts,
            "If somebody can't connect, open the TCP port named below in your router by hand, and start with `pooch host --public-address <your public address>`.",
        ),
        ReachFacts::DoubleNat(_) => f(
            "reach.double_nat",
            Level::Problem,
            "Your router let Pooch in, but your internet provider has another router in front of it, so people outside can't reach you.",
        )
        .act(
            ActionKind::AskProvider,
            "Ask your internet provider for a public IPv4 address of your own. Until then, only people on your own network can join.",
        ),
        ReachFacts::BackupRelay(url) => f(
            "reach.backup",
            Level::Ok,
            format!("People connect through your backup server ({url})."),
        ),
        ReachFacts::LanOnly if mapping.is_some_and(|m| m.tried && !m.answered()) => f(
            "reach.router_silent",
            Level::Problem,
            "Only people on your own network can join: Pooch got no answer from your router.",
        )
        .act(
            ActionKind::EnableRouterMapping,
            "UPnP may be off in the router's settings, or a firewall on this computer kept the answer out. Or open both ports below in the router by hand, and start with `pooch host --public-address <your public address>`.",
        ),
        ReachFacts::LanOnly => f(
            "reach.lan_only",
            Level::Problem,
            "Only people on your own network can join: your router didn't let Pooch in automatically.",
        )
        .act(
            ActionKind::EnableRouterMapping,
            "Turn on UPnP in your router's settings. Or open both ports below in it by hand, and start with `pooch host --public-address <your public address>`.",
        ),
    };
    let mut finding = finding;
    finding.detail.extend(details);
    out.push(finding);
    if tunnel {
        out.push(
            f(
                "reach.tunnel_not_built",
                Level::Note,
                "One-click tunnels aren't built yet. When they are, they'll be opt-in, because the tunnel company would see who connects.",
            )
            .act(
                ActionKind::UseBackupServer,
                "For a new community, a member's server can stand in: `pooch relay` there, and `pooch host --backup-relay <its address>` when you start the community.",
            ),
        );
    }
}

/// Renders findings for a terminal.
pub fn render(findings: &[Finding], verbose: bool) -> String {
    let mut s = String::new();
    for fi in findings {
        let mark = match fi.level {
            Level::Ok => "ok  ",
            Level::Note => "note",
            Level::Problem => "FIX ",
        };
        let _ = writeln!(s, "[{mark}] {}", fi.message);
        if let Some(a) = &fi.action
            && fi.level != Level::Ok
        {
            let _ = writeln!(s, "       → {a}");
        }
        if verbose {
            let _ = writeln!(s, "       code: {}", fi.code);
            for d in &fi.detail {
                let _ = writeln!(s, "       {d}");
            }
        }
    }
    let problems = findings
        .iter()
        .filter(|f| f.level == Level::Problem)
        .count();
    let _ = writeln!(
        s,
        "\n{}",
        match problems {
            0 => "Everything that matters looks fine.".to_string(),
            1 => "1 thing needs fixing.".to_string(),
            n => format!("{n} things need fixing."),
        }
    );
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_797_724_800_000;

    fn healthy() -> Facts {
        Facts {
            version: "0.1.0".into(),
            data_dir: "/home/u/.local/share/pooch".into(),
            data_dir_source: "standard".into(),
            data_dir_exists: true,
            data_dir_writable: true,
            communities: vec![CommunityFacts {
                name: "pack".into(),
                id: "ab".repeat(32),
                profiles: vec![ProfileFacts {
                    label: "you".into(),
                    dir: "/d/me".into(),
                    old: false,
                    config_ok: true,
                    keys: vec![
                        ("device.key".into(), KeyState::Private),
                        ("transport.key".into(), KeyState::Private),
                    ],
                    log: LogState::Intact { records: 12 },
                    in_use: false,
                    server: ServerCheck::Answered,
                    files: None,
                    put_back: false,
                }],
            }],
            joining: ("/d/joining".into(), Vec::new()),
            now_ms: NOW,
            newest_seen_ms: Some(NOW - 1000),
            reach: None,
            mapping: None,
            ports: None,
            tunnel_requested: false,
            invite_link: None,
        }
    }

    const JARGON: &[&str] = &["NAT ", "UPnP", " port ", "relay", "CBOR", "entry", "hash"];

    fn assert_plain(findings: &[Finding]) {
        for fi in findings {
            for j in JARGON {
                assert!(
                    !fi.message.contains(j),
                    "jargon {j:?} in {}: {}",
                    fi.code,
                    fi.message
                );
            }
        }
    }

    #[test]
    fn healthy_member_snapshot() {
        let fs = diagnose(&healthy());
        assert_plain(&fs);
        assert_eq!(
            render(&fs, false),
            "[ok  ] This is Pooch 0.1.0.
[ok  ] Pooch's data folder is fine.
[ok  ] Your secrets for you in pack are private.
[ok  ] Saved messages for you in pack are intact.
[ok  ] The community answers (you in pack).
[ok  ] The clock looks right.

Everything that matters looks fine.
"
        );
    }

    #[test]
    fn simulated_failures_snapshot() {
        let mut facts = healthy();
        let p = &mut facts.communities[0].profiles[0];
        p.keys[0].1 = KeyState::Exposed(0o644);
        p.keys[1].1 = KeyState::Missing;
        p.log = LogState::TornTail {
            records: 11,
            dropped_bytes: 37,
            reason: "incomplete record".into(),
        };
        p.server = ServerCheck::NoAnswer {
            tried: "http://192.168.1.20:4433".into(),
        };
        facts.newest_seen_ms = Some(NOW + 20 * 60_000);
        let fs = diagnose(&facts);
        assert_plain(&fs);
        assert_eq!(
            render(&fs, false),
            "[ok  ] This is Pooch 0.1.0.
[ok  ] Pooch's data folder is fine.
[FIX ] Other people using this computer could read your secret for you in pack.
       → Run `pooch doctor --fix` to make it private.
[FIX ] The secret that proves who you are (you in pack) is missing.
       → Link this device again with `pooch device add` on another device, or restore a backup.
[note] The last change saved for you in pack was cut off, probably by a crash. Pooch will drop it and fetch it again from the community.
       → Nothing to do: it repairs itself next time Pooch opens this community.
[FIX ] Can't reach the community's server (you in pack).
       → Check that the host's computer is on and running Pooch, and that you're online. If both are so, a firewall on the host's computer may keep you out, or it has a new address: ask for a new invite link and run `pooch join` with it.
[note] This computer's clock seems about 20 minutes behind other members'. Message times may look odd; nothing else is affected.
       → Turn on automatic date and time in your system settings.

3 things need fixing.
"
        );
        let verbose = render(&fs, true);
        assert!(verbose.contains("code: keys.exposed"));
        assert!(verbose.contains("/d/me/device.key has mode 644"));
        assert!(verbose.contains("11 good records, 37 bytes after them (incomplete record)"));
    }

    /// On Windows every profile had the same line once per key file, and
    /// the app's Connection panel stopped at the second one.
    #[test]
    fn two_key_files_with_the_same_trouble_are_one_finding() {
        for (state, code) in [
            (KeyState::NotChecked, "keys.not_checked"),
            (KeyState::Exposed(0o644), "keys.exposed"),
            (KeyState::Fixed(0o644), "keys.fixed"),
            (KeyState::Missing, "keys.missing"),
        ] {
            let mut facts = healthy();
            let c = &mut facts.communities[0];
            for k in &mut c.profiles[0].keys {
                k.1 = state.clone();
            }
            // Each profile has its own.
            let mut host = c.profiles[0].clone();
            host.label = "the host".into();
            host.dir = "/d/host".into();
            c.profiles.push(host);
            let fs = diagnose(&facts);
            assert_plain(&fs);
            let mine: Vec<_> = fs.iter().filter(|f| f.code == code).collect();
            assert_eq!(mine.len(), 2, "{code}: one per profile");
            assert_eq!(mine[0].detail.len(), 2, "{code}: names both files");
            assert!(mine[0].detail[0].starts_with("/d/me/device.key"));
            assert!(mine[0].detail[1].starts_with("/d/me/transport.key"));
            for (i, a) in fs.iter().enumerate() {
                let same = |b: &Finding| (a.code, &a.message) == (b.code, &b.message);
                assert!(!fs[i + 1..].iter().any(same), "twice: {}", a.message);
            }
        }
    }

    /// What an unfinished join keeps has a finding of its own, one for all
    /// its files, and beside the profiles' (spike 17).
    #[test]
    fn the_files_of_unfinished_joins_are_looked_at_too() {
        for (state, code) in [
            (KeyState::Private, "keys.ok"),
            (KeyState::NotChecked, "keys.not_checked"),
            (KeyState::Exposed(0o644), "keys.exposed"),
            (KeyState::Fixed(0o644), "keys.fixed"),
        ] {
            let mut facts = healthy();
            facts.communities[0].profiles[0].keys[0].1 = state.clone();
            facts.joining.1 = ["a.cbor", "b.cbor"]
                .map(|n| (n.into(), state.clone()))
                .into();
            let fs = diagnose(&facts);
            assert_plain(&fs);
            let of: Vec<_> = fs.iter().filter(|f| f.code == code).collect();
            assert_eq!(of.len(), 2, "{code}: the profile's and the joins'");
            assert!(of[1].message.contains("haven't finished joining"));
            if state != KeyState::Private {
                assert_eq!(of[1].detail.len(), 2);
                assert!(of[1].detail[0].starts_with("/d/joining/a.cbor"));
            }
        }
    }

    #[test]
    fn a_fixed_key_is_reported_as_fixed() {
        let mut facts = healthy();
        facts.communities[0].profiles[0].keys[0].1 = KeyState::Fixed(0o644);
        let fs = diagnose(&facts);
        assert_plain(&fs);
        assert_eq!(
            render(&fs, false),
            "[ok  ] This is Pooch 0.1.0.
[ok  ] Pooch's data folder is fine.
[ok  ] Fixed: your secret for you in pack was readable by others; now it's private.
[ok  ] Saved messages for you in pack are intact.
[ok  ] The community answers (you in pack).
[ok  ] The clock looks right.

Everything that matters looks fine.
"
        );
        assert!(render(&fs, true).contains("/d/me/device.key was mode 644, now 600"));
    }

    #[test]
    fn hosting_cases_are_explained_without_jargon() {
        let cases = [
            ReachFacts::Loopback,
            ReachFacts::PublicIp("203.0.114.7".into()),
            ReachFacts::Mapped {
                external: "81.2.3.4".into(),
                relay_mapped: true,
            },
            ReachFacts::Mapped {
                external: "81.2.3.4".into(),
                relay_mapped: false,
            },
            ReachFacts::DoubleNat("100.64.1.1".into()),
            ReachFacts::BackupRelay("http://198.51.100.9:4433".into()),
            ReachFacts::LanOnly,
        ];
        for r in cases {
            let mut facts = healthy();
            facts.reach = Some(r.clone());
            facts.mapping = Some(MappingFacts {
                tried: true,
                protocols: Some((true, false, false)),
                udp: Some("81.2.3.4:4434".into()),
                tcp: None,
            });
            facts.tunnel_requested = true;
            let fs = diagnose(&facts);
            let reach: Vec<_> = fs.iter().filter(|f| f.code.starts_with("reach.")).collect();
            assert_eq!(reach.len(), 2, "{r:?}");
            // Each problem comes with exactly one action, and its kind
            // (spike 7: what an app phrases in its own words).
            for fi in &reach {
                if fi.level != Level::Ok {
                    assert!(fi.action.is_some(), "{r:?}");
                    assert_ne!(fi.action_kind, ActionKind::None, "{r:?}");
                }
                assert_eq!(fi.action.is_some(), fi.action_kind != ActionKind::None);
                assert!(!fi.message.contains("UPnP") && !fi.message.contains("NAT "));
            }
            assert!(render(&fs, true).contains("TCP (relay): not mapped"));
        }
        let mut facts = healthy();
        facts.reach = Some(ReachFacts::LanOnly);
        let text = render(&diagnose(&facts), false);
        assert!(text.contains(
            "[FIX ] Only people on your own network can join: your router didn't let Pooch in automatically."
        ));
        for f in diagnose(&facts) {
            let advice = f.action.unwrap_or_default();
            assert!(!advice.contains("relay"), "only a new community: {advice}");
        }
    }

    /// A router that gave no answer may have given one: a firewall here
    /// drops it on the way in.
    #[test]
    fn a_silent_router_isnt_blamed_for_a_firewall_here() {
        let silent = MappingFacts {
            tried: true,
            protocols: Some((false, false, false)),
            ..Default::default()
        };
        let mut facts = healthy();
        facts.reach = Some(ReachFacts::LanOnly);
        for m in [
            silent.clone(),
            MappingFacts {
                protocols: None,
                ..silent
            },
        ] {
            facts.mapping = Some(m);
            let fs = diagnose(&facts);
            assert_plain(&fs);
            let f = fs.iter().find(|f| f.code.starts_with("reach.")).unwrap();
            assert_eq!(f.code, "reach.router_silent");
            assert!(f.message.contains("no answer"), "{}", f.message);
            let what = f.action.as_deref().unwrap();
            assert!(
                what.contains("may be off") && what.contains("firewall"),
                "{what}"
            );
        }
    }

    #[test]
    fn a_host_is_told_its_ports_and_about_the_firewall() {
        let mut facts = healthy();
        let ports = |ufw| Ports {
            tcp: 26248,
            udp: 22342,
            ufw,
            lines: vec!["sudo ufw allow 26248/tcp".into(), "second".into()],
        };
        for (ufw, code, said) in [
            (Ufw::On, "firewall.ufw", "(ufw) is on"),
            (Ufw::Unknown, "firewall.ufw", "(ufw) may be on"),
            (Ufw::Off, "firewall.ports", "may be in the way"),
            (Ufw::Absent, "firewall.ports", "may be in the way"),
        ] {
            facts.ports = Some(ports(ufw));
            let fs = diagnose(&facts);
            assert_plain(&fs);
            let f = fs.iter().find(|f| f.code.starts_with("firewall.")).unwrap();
            assert_eq!(f.code, code);
            for s in [said, "26248 (TCP)", "22342 (UDP)"] {
                assert!(f.message.contains(s), "{s}: {}", f.message);
            }
            // It can't be seen, so nothing is claimed to be wrong.
            assert_ne!(f.level, Level::Problem);
            let lines = render(&fs, false).contains("\n         sudo ufw allow 26248/tcp\n");
            assert_eq!(lines, code == "firewall.ufw");
        }
    }

    #[test]
    fn a_server_that_was_put_back_is_a_problem_until_it_has_everything() {
        let mut facts = healthy();
        assert!(!diagnose(&facts).iter().any(|f| f.code == "host.put_back"));
        facts.communities[0].profiles[0].put_back = true;
        let fs = diagnose(&facts);
        assert_plain(&fs);
        let f = fs.iter().find(|f| f.code == "host.put_back").unwrap();
        assert_eq!(f.level, Level::Problem);
        for said in [
            "put back",
            "missing",
            "recovery codes",
            "isn't fully checked",
        ] {
            assert!(f.message.contains(said), "{said}: {}", f.message);
        }
    }

    #[test]
    fn nearly_full_storage_for_files_is_a_warning() {
        const GB: u64 = 1024 * 1024 * 1024;
        let at = |used: u64| {
            let mut facts = healthy();
            facts.communities[0].profiles[0].files = Some((used, 10 * GB));
            let fs = diagnose(&facts);
            assert_plain(&fs);
            fs.into_iter()
                .find(|f| f.code.starts_with("files."))
                .unwrap()
        };
        assert_eq!(at(0).level, Level::Ok);
        assert_eq!(at(8 * GB - 1).level, Level::Ok);
        let f = at(8 * GB + GB / 2);
        assert_eq!((f.code, f.level), ("files.nearly_full", Level::Note));
        assert_eq!(
            f.message,
            "Storage for files in pack is nearly full (8.5 GB of 10 GB)."
        );
        assert_eq!(f.action_kind, ActionKind::MakeRoomForFiles);
        assert_eq!(at(10 * GB).level, Level::Problem);
    }

    #[test]
    fn empty_and_broken_data_folders() {
        let mut facts = healthy();
        facts.communities.clear();
        facts.data_dir_exists = false;
        let fs = diagnose(&facts);
        assert!(fs.iter().any(|f| f.code == "data.missing"));
        facts.data_dir_exists = true;
        facts.data_dir_writable = false;
        let fs = diagnose(&facts);
        assert!(
            fs.iter()
                .any(|f| f.code == "data.read_only" && f.level == Level::Problem)
        );
        assert!(fs.iter().any(|f| f.code == "community.none"));
        facts.now_ms = 1_000;
        let fs = diagnose(&facts);
        assert!(fs.iter().any(|f| f.code == "clock.wrong"));
    }
}
