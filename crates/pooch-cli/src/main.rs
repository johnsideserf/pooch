//! `pooch`: the command-line app for the proof of concept (spikes 3–5).
//!
//! Everything a person does goes through here: host a community, join one
//! from a link, chat in channels, restricted channels and DMs, run tasks,
//! add a device, add an agent and serve it over MCP, and ask `pooch
//! doctor` what's wrong. The logic lives in `pooch-core`; this file asks
//! questions, prints, and turns errors into one plain sentence plus one
//! thing to do.
//!
//! Since spike 5 the chat commands (`say`, `read`, `channel …`, `dm`,
//! `members`, `outbox` and task changes) run on the `pooch-client` API
//! the desktop app will use (module `chat`); posts go through the
//! persistent outbox. Hosting, joining, invites, devices, agents, MCP,
//! doctor and `task open` still use `pooch-core` directly.

mod chat;
mod devices;
mod files;
mod licences;
mod moderation;
mod recovery;
mod search;
mod tasks;
mod ui;
mod who;

use std::io::IsTerminal;
use std::net::{IpAddr, Ipv4Addr};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use clap::{Args, Parser, Subcommand};
use pooch_client::TaskUpdate;
use pooch_core::CoreError;
use pooch_core::control::Ended;
use pooch_core::doctor::{DoctorOptions, gather};
use pooch_core::host::HostEvent;
use pooch_core::net::{
    HostStart, JoinAs, Session, identity_of, join, run_backup_relay, start_host,
};
use pooch_core::profile::Settings;
use pooch_core::setup::{HostSetup, create_community, pick_community};
use pooch_store::paths::{self, DataDirSource};

/// How long to wait for the community when running a command.
const CONNECT_WAIT: Duration = Duration::from_secs(30);
/// How long to wait, at the end of a command, for connections to close.
const CLOSE_WAIT: Duration = Duration::from_secs(5);

#[derive(Parser, Debug)]
#[command(
    name = "pooch",
    version = pooch_core::VERSION,
    about = "Pooch: chat for small communities and their agents (proof of concept)"
)]
struct Cli {
    /// Where Pooch keeps its data (default: your system's app-data folder;
    /// also settable with POOCH_DATA_DIR).
    #[arg(long, global = true)]
    data_dir: Option<PathBuf>,
    /// Which community (name or ID start), if you're in more than one.
    #[arg(long, global = true)]
    community: Option<String>,
    /// Show technical details.
    #[arg(long, short, global = true)]
    verbose: bool,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand, Debug)]
enum Cmd {
    /// Start a community on this computer (first time: create it).
    Host(HostArgs),
    /// Join a community from an invite link.
    Join {
        /// The invite link.
        link: String,
        /// A name for this device.
        #[arg(long, default_value = "my computer")]
        device_name: String,
        /// Your name in the community (everyone there sees it). Asked
        /// for if there's a terminal; without one, your key name is kept.
        #[arg(long)]
        name: Option<String>,
    },
    /// Your name, avatar and "appear offline" in this community.
    Profile {
        /// Your display name (everyone in the community sees it; "" goes
        /// back to your key name).
        #[arg(long)]
        name: Option<String>,
        /// An avatar: an emoji, or `hue:N` for a colour (0–9).
        #[arg(long)]
        avatar: Option<String>,
        /// Appear offline ("on") or show when you're online ("off").
        #[arg(long, value_parser = ["on", "off"])]
        appear_offline: Option<String>,
    },
    /// A private nickname for someone, on this computer only.
    Nickname {
        /// Who: a name or key name from `pooch members`.
        who: String,
        /// The nickname (leave out to remove it).
        nickname: Option<String>,
    },
    /// The number to compare with someone (`pooch member check` does more).
    Verify {
        /// Who: a name or key name from `pooch members`.
        who: String,
    },
    /// Agents' approval requests: list, approve, deny.
    #[command(subcommand)]
    Approval(ApprovalCmd),
    /// Post a message: in a channel (`general`), a DM (`@member-3fa2c1`,
    /// or `@a,b` for a group DM) or a task (its title). Works offline: it
    /// waits in the outbox.
    Say {
        /// Where: a channel name, `@person` for a DM, or a task title.
        channel: String,
        /// The message.
        text: String,
    },
    /// Send files or pictures (up to 10 in one message). They're encrypted
    /// on this computer. Works offline: they wait in the outbox.
    SendFile {
        /// Where: a channel name, `@person` for a DM, or a task title.
        channel: String,
        /// The files.
        #[arg(required = true)]
        files: Vec<PathBuf>,
        /// A message to go with them.
        #[arg(long, default_value = "")]
        text: String,
        /// What a picture shows, for people who can't see it (once per
        /// file, in the same order).
        #[arg(long)]
        describe: Vec<String>,
        /// Send the exact file. Otherwise Pooch removes hidden details,
        /// such as where a photo was taken, from pictures.
        #[arg(long)]
        keep_original: bool,
        /// Don't ask before sending a file that may hold hidden details.
        #[arg(long, short)]
        yes: bool,
    },
    /// Save a file someone sent. Never overwrites or opens anything.
    SaveFile {
        /// Where it was sent: a channel name, `@person` or a task title.
        channel: String,
        /// Its name, or its code from `pooch read` (like a1b2c3d4-1).
        file: String,
        /// The folder to save it in.
        #[arg(long, default_value = ".")]
        to: PathBuf,
    },
    /// Show recent messages in a channel, DM (`@person`) or task.
    Read {
        /// Where: a channel name, `@person` for a DM, or a task title.
        channel: String,
        /// How many messages.
        #[arg(long, default_value_t = 20)]
        limit: usize,
        /// Show each message's ID (for `pooch message delete`).
        #[arg(long)]
        ids: bool,
    },
    /// Search the messages on this computer. It works without a
    /// connection and makes none: nobody can tell that you searched.
    Search {
        /// Words to look for: all of them, in any order. For an exact
        /// phrase: '"game night"'.
        words: Vec<String>,
        /// Only in this channel, or a DM (`@person`).
        #[arg(long = "in", value_name = "CHANNEL")]
        channel: Option<String>,
        /// Only from this person ("me", or a name from `pooch members`).
        #[arg(long, value_name = "PERSON")]
        from: Option<String>,
        /// Only messages with a file.
        #[arg(long)]
        files: bool,
        /// How many to show, newest first.
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    /// What downloaded files take on this computer; limit or clear them.
    Files {
        /// The most they may take, in GB.
        #[arg(long, value_name = "GB")]
        limit: Option<f64>,
        /// Remove them. You can download them again while the community
        /// still has them.
        #[arg(long)]
        clear: bool,
    },
    /// Delete a message.
    #[command(subcommand)]
    Message(MessageCmd),
    /// People: remove, ban, unban, change roles (moderators and admins).
    #[command(subcommand)]
    Member(MemberCmd),
    /// Who removed, banned or changed whom (moderators and up).
    #[command(subcommand)]
    Moderation(ModerationCmd),
    /// Channels: list, create, add, remove, rename.
    #[command(subcommand)]
    Channel(ChannelCmd),
    /// Start (or find) a DM with one or more members.
    Dm {
        /// Who: names from `pooch members` (e.g. member-3fa2c1).
        #[arg(required = true)]
        people: Vec<String>,
    },
    /// What's waiting to be sent, and retry or discard what wasn't.
    Outbox {
        /// Try a "not sent" item again.
        #[arg(long)]
        retry: Option<u64>,
        /// Drop an item that hasn't gone out.
        #[arg(long)]
        discard: Option<u64>,
    },
    /// Threads: start one on a message, or list a channel's.
    #[command(subcommand)]
    Thread(ThreadCmd),
    /// Tasks: open, assign, start, block, done, due, show, board.
    #[command(subcommand)]
    Task(TaskCmd),
    /// Who's in the community.
    Members,
    /// Make a new invite link.
    Invite {
        /// Days it works for.
        #[arg(long, default_value_t = 7)]
        days: u64,
        /// How many people may use it (default: any number).
        #[arg(long)]
        uses: Option<u32>,
    },
    /// Add, link, list or remove your devices.
    #[command(subcommand)]
    Device(DeviceCmd),
    /// Your recovery code: save it, or use it to get your account back.
    #[command(subcommand)]
    Recovery(RecoveryCmd),
    /// Agents.
    #[command(subcommand)]
    Agent(AgentCmd),
    /// Serve an agent over MCP on stdin/stdout (for agent frameworks).
    Mcp {
        /// The agent's name.
        #[arg(long)]
        agent: String,
    },
    /// Run a backup relay for a community whose host is hard to reach.
    Relay {
        /// Where to listen.
        #[arg(long, default_value = "0.0.0.0:4433")]
        bind: std::net::SocketAddr,
        /// The address people reach it at, if different (e.g.
        /// http://203.0.113.7:4433).
        #[arg(long)]
        public_url: Option<String>,
    },
    /// Check that everything works, and say what to do if not.
    Doctor {
        /// Fix what can be fixed (secret file permissions).
        #[arg(long)]
        fix: bool,
        /// Don't contact the community's server or the router.
        #[arg(long)]
        offline: bool,
        /// Don't ask the router to open the way in.
        #[arg(long)]
        no_port_mapping: bool,
        /// Also make a fresh invite link.
        #[arg(long)]
        invite: bool,
    },
    /// Pooch's licence, and the licences of the work by others in it.
    #[command(alias = "licenses")]
    Licences,
}

#[derive(Args, Debug)]
struct HostArgs {
    /// Use the defaults, ask nothing.
    #[arg(long, short)]
    yes: bool,
    /// Community name.
    #[arg(long)]
    name: Option<String>,
    /// Can new members read history from before they joined?
    #[arg(long, value_parser = ["everything", "from-join"])]
    history: Option<String>,
    /// Direct (available now) or Private (coming later).
    #[arg(long, value_parser = ["direct", "private"])]
    mode: Option<String>,
    /// Only this computer can connect (testing).
    #[arg(long)]
    local: bool,
    /// Don't ask the router to open the way in.
    #[arg(long)]
    no_port_mapping: bool,
    /// A member-run backup relay (from `pooch relay`). Only for a new
    /// community.
    #[arg(long)]
    backup_relay: Option<String>,
    /// Your public IPv4 address, after you opened both ports in the router
    /// by hand ("none" to forget it; kept for next time).
    #[arg(long, value_name = "ADDRESS")]
    public_address: Option<String>,
    /// Ask for a tunnel (not built yet; explains the options).
    #[arg(long)]
    tunnel: bool,
    /// Your name in the community (everyone there sees it).
    #[arg(long)]
    your_name: Option<String>,
    /// Relay port (TCP); default picks one and keeps it.
    #[arg(long, default_value_t = 0)]
    relay_port: u16,
    /// Connection port (UDP); default picks one and keeps it.
    #[arg(long, default_value_t = 0)]
    quic_port: u16,
    /// The largest file people can send, in MB (kept for next time; 100
    /// at first).
    #[arg(long, value_name = "MB")]
    max_file: Option<u64>,
    /// How much of this computer's disk all files together may take, in
    /// GB (kept for next time; 10 at first).
    #[arg(long, value_name = "GB")]
    max_storage: Option<u64>,
    /// Stop after this many seconds (for scripts and tests).
    #[arg(long, hide = true)]
    run_for: Option<u64>,
}

#[derive(Subcommand, Debug)]
enum ChannelCmd {
    /// Channels and DMs you can see.
    List,
    /// Make a channel (admins).
    Create {
        /// Its name (letters, digits, - and _).
        name: String,
        /// Only the people in this channel and whoever runs the server can read it.
        #[arg(long)]
        restricted: bool,
    },
    /// Add people to a restricted channel (admins).
    Add {
        /// The channel.
        channel: String,
        /// Who: names from `pooch members`.
        #[arg(required = true)]
        people: Vec<String>,
        /// Don't ask, even if there is a reason to be careful.
        #[arg(long, short)]
        yes: bool,
    },
    /// Remove people from a restricted channel (admins).
    Remove {
        /// The channel.
        channel: String,
        /// Who: names from `pooch members`.
        #[arg(required = true)]
        people: Vec<String>,
    },
    /// Rename a channel (admins). Its messages stay.
    Rename {
        /// The channel.
        channel: String,
        /// The new name.
        name: String,
    },
    /// Show a channel's topic, or set it (admins).
    Topic {
        /// The channel.
        channel: String,
        /// The new topic ("" clears it).
        topic: Option<String>,
    },
    /// Make a channel restricted to you and these people (admins).
    /// Everyone else stops getting new messages there, but whoever runs the
    /// server can still read it.
    Restrict {
        /// The channel.
        channel: String,
        /// Who else stays in: names from `pooch members`.
        people: Vec<String>,
        /// Don't ask, even if there is a reason to be careful.
        #[arg(long, short)]
        yes: bool,
    },
    /// Open a restricted channel to everyone again (admins).
    Open {
        /// The channel.
        channel: String,
    },
}

#[derive(Subcommand, Debug)]
enum MessageCmd {
    /// Delete one of your messages, or as a moderator anyone's in a
    /// channel, for everyone. In a DM people can only delete their own.
    Delete {
        /// Where: a channel name, `@person` for a DM, or a task title.
        channel: String,
        /// Its ID, from `pooch read --ids`.
        id: String,
        /// Don't ask.
        #[arg(long, short)]
        yes: bool,
    },
}

#[derive(Subcommand, Debug)]
enum MemberCmd {
    /// Make sure someone is who they seem: shows a number to compare with
    /// them, in person or on a call. Whether it matched is remembered on
    /// this computer only.
    Check {
        /// Who: a name or ID from `pooch members`.
        who: String,
        /// The numbers match: remember it.
        #[arg(long = "match", conflicts_with_all = ["no_match", "undo"])]
        matched: bool,
        /// The numbers don't match: remember it, and what to do now.
        #[arg(long, conflicts_with = "undo")]
        no_match: bool,
        /// Forget what you said before.
        #[arg(long)]
        undo: bool,
    },
    /// Remove someone. They can come back with a new invite link.
    Remove {
        /// Who: a name or key name from `pooch members`.
        who: String,
        /// Also turn off every open invite link.
        #[arg(long)]
        links_off: bool,
        /// Don't ask.
        #[arg(long, short)]
        yes: bool,
    },
    /// Ban someone: no invite lets them back in until the ban is lifted.
    /// Also turns off every open invite link. Works for someone who was
    /// removed before, too.
    Ban {
        /// Who: a name or key name from `pooch members`, or the name of
        /// someone who was removed.
        who: String,
        /// Also delete their messages this far back.
        #[arg(long, value_parser = ["hour", "day", "week", "all"])]
        delete: Option<String>,
        /// Leave the open invite links on.
        #[arg(long)]
        keep_links: bool,
        /// Don't ask.
        #[arg(long, short)]
        yes: bool,
    },
    /// Lift a ban. They still need a new invite link to come back.
    Unban {
        /// Who: a name or key name from `pooch member banned`.
        who: String,
    },
    /// Make someone a member, moderator or admin (admins).
    Role {
        /// Who: a name or key name from `pooch members`.
        who: String,
        /// The role.
        #[arg(value_parser = ["member", "moderator", "admin"])]
        role: String,
        /// Don't ask, even if there is a reason to be careful.
        #[arg(long, short)]
        yes: bool,
    },
    /// Everyone who is banned (moderators and up).
    Banned,
    /// Turn off every open invite link (moderators and up).
    LinksOff,
    /// People who removed or banned each other while disconnected: the
    /// owner decides.
    Review {
        /// Who to decide about.
        #[arg(requires = "decision")]
        who: Option<String>,
        /// Uphold it, or dismiss it (they stay).
        #[arg(value_parser = ["uphold", "dismiss"])]
        decision: Option<String>,
    },
}

#[derive(Subcommand, Debug)]
enum ModerationCmd {
    /// Show it, oldest first.
    Log {
        /// How many lines.
        #[arg(long, default_value_t = 50)]
        limit: usize,
    },
}

#[derive(Subcommand, Debug)]
enum ApprovalCmd {
    /// Approval requests in a channel.
    List {
        /// The channel.
        channel: String,
    },
    /// Approve an agent's request (its owner, or an admin if asked).
    Approve {
        /// The channel.
        channel: String,
        /// The request's ID (from `pooch approval list`).
        id: String,
    },
    /// Deny an agent's request.
    Deny {
        /// The channel.
        channel: String,
        /// The request's ID (from `pooch approval list`).
        id: String,
    },
}

#[derive(Subcommand, Debug)]
enum ThreadCmd {
    /// Start a thread on a message.
    Open {
        /// The channel, or a person (@name) for a DM.
        channel: String,
        /// The message's ID (see `pooch read CHANNEL --ids`).
        message: String,
        /// A title (default: the start of the message).
        title: Option<String>,
    },
    /// The threads in a channel.
    List {
        /// The channel, or a person (@name) for a DM.
        channel: String,
    },
}

#[derive(Subcommand, Debug)]
enum TaskCmd {
    /// Open a task in a channel.
    Open {
        /// The channel.
        channel: String,
        /// What needs doing.
        title: String,
    },
    /// Assign a task ("me", "nobody", or a member from `pooch members`).
    Assign {
        /// The task's title, or the start of its ID.
        task: String,
        /// Who: "me", "nobody", or a name from `pooch members`.
        who: String,
    },
    /// Mark a task in progress (this also makes a thread a task).
    Start {
        /// The task's title, or the start of its ID.
        task: String,
    },
    /// Mark a task blocked.
    Block {
        /// The task's title, or the start of its ID.
        task: String,
    },
    /// Mark a task done.
    Done {
        /// The task's title, or the start of its ID.
        task: String,
    },
    /// Say when a task is due.
    Due {
        /// The task's title, or the start of its ID.
        task: String,
        /// The day, as year-month-day (2027-01-05), or "none".
        date: String,
    },
    /// Show a task and its thread.
    Show {
        /// The task's title, or the start of its ID.
        task: String,
    },
    /// A channel's tasks, by status.
    Board {
        /// The channel, or a person (@name) for a DM.
        channel: String,
        /// Only those assigned to you.
        #[arg(long)]
        mine: bool,
    },
}

impl TaskCmd {
    /// The task and what a command changes about it (nothing, for those
    /// that only show something).
    fn change(self) -> (String, TaskUpdate) {
        let status = |s: &str| TaskUpdate {
            status: Some(s.into()),
            ..TaskUpdate::default()
        };
        match self {
            TaskCmd::Assign { task, who } => (
                task,
                TaskUpdate {
                    assignee: Some(who),
                    ..TaskUpdate::default()
                },
            ),
            TaskCmd::Due { task, date } => (
                task,
                TaskUpdate {
                    due: Some(date),
                    ..TaskUpdate::default()
                },
            ),
            TaskCmd::Start { task } => (task, status("in progress")),
            TaskCmd::Block { task } => (task, status("blocked")),
            TaskCmd::Done { task } => (task, status("done")),
            TaskCmd::Open { channel: t, .. }
            | TaskCmd::Board { channel: t, .. }
            | TaskCmd::Show { task: t } => (t, TaskUpdate::default()),
        }
    }
}

#[derive(Subcommand, Debug)]
enum DeviceCmd {
    /// On a device you already use: show a code for the new device.
    Add,
    /// On the new device: enter the code the other device shows.
    Link {
        /// The code (or the text in the QR code).
        code: String,
        /// A name for this device.
        #[arg(long, default_value = "my other device")]
        device_name: String,
    },
    /// Show your devices in this community.
    List,
    /// Remove one of your devices, such as one you lost. It gets nothing
    /// new after that, and it can't be undone.
    Remove {
        /// The device: its ID or name from `pooch device list`.
        device: String,
        /// Yes, the device you're using now.
        #[arg(long)]
        this_device: bool,
        /// Yes, your only device: nobody can be you here after that.
        #[arg(long)]
        last_device: bool,
        /// Don't ask.
        #[arg(long, short)]
        yes: bool,
    },
}

#[derive(Subcommand, Debug)]
enum RecoveryCmd {
    /// Whether you have a code here, and whether you saved it.
    Status,
    /// Show the code so that you can write it down. It asks for two parts
    /// of it back, and then it isn't on this device any more.
    Save,
    /// Go without a code: it is deleted, and there can't be another. The
    /// owner can't.
    Skip {
        /// Don't ask.
        #[arg(long, short)]
        yes: bool,
    },
    /// Get your account back with the code. It asks for the code: never put
    /// it on the command line. This device becomes your only one there.
    Use {
        /// The community's address, as you wrote it down, or any invite
        /// link to it. Not needed on a computer that knows the community.
        /// If you were removed: a new invite link.
        address: Option<String>,
        /// A name for this device.
        #[arg(long, default_value = "my computer")]
        device_name: String,
        /// Don't ask.
        #[arg(long, short)]
        yes: bool,
    },
    /// What your devices changed in the community, latest first, and undo
    /// some of it with the role you have now.
    Review {
        /// Undo this change (the first column of the list).
        #[arg(long, value_name = "CHANGE")]
        undo: Vec<String>,
        /// The whole list.
        #[arg(long)]
        all: bool,
    },
    /// Get a new code, if somebody may have seen yours. It asks for the
    /// code you have now.
    Replace,
}

#[derive(Subcommand, Debug)]
enum AgentCmd {
    /// Add an agent that acts for you, using an invite link.
    Add {
        /// The agent's name.
        name: String,
        /// An invite link (from `pooch invite`).
        link: String,
    },
    /// Pause one of your agents: it can't post until you resume it.
    Pause {
        /// The agent (its name, or its key name from `pooch members`).
        agent: String,
    },
    /// Resume a paused agent.
    Resume {
        /// The agent.
        agent: String,
    },
    /// Let an agent open files. It needs a yes from the person who runs it
    /// and from an admin; whoever runs this gives theirs.
    AllowFiles {
        /// The agent.
        agent: String,
    },
    /// Stop an agent from opening files.
    DenyFiles {
        /// The agent.
        agent: String,
    },
    /// Mute an agent for everyone (admins).
    Mute {
        /// The agent.
        agent: String,
    },
    /// Unmute an agent (admins).
    Unmute {
        /// The agent.
        agent: String,
    },
}

/// The stack every command gets. The main thread's depends on the system:
/// 1 MB on Windows, too little for the bigger commands in a debug build.
const STACK: usize = 8 * 1024 * 1024;

fn main() -> ExitCode {
    let run = std::thread::Builder::new()
        .name("pooch".into())
        .stack_size(STACK)
        .spawn(start);
    match run {
        // A panic has already printed its message.
        Ok(t) => t.join().unwrap_or(ExitCode::from(101)),
        Err(e) => {
            eprintln!("Pooch couldn't start: {e}");
            ExitCode::FAILURE
        }
    }
}

fn start() -> ExitCode {
    let cli = Cli::parse();
    if matches!(cli.cmd, Cmd::Licences) {
        return licences::print();
    }
    let rt = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("Pooch couldn't start: {e}");
            return ExitCode::FAILURE;
        }
    };
    let verbose = cli.verbose;
    match rt.block_on(run(cli)) {
        Ok(code) => code,
        Err(e) => {
            ui::print_error(&e, verbose);
            ExitCode::FAILURE
        }
    }
}

/// A failure from the core (most commands) or the client API (chat).
#[derive(Debug)]
pub enum Failure {
    /// From `pooch-core`.
    Core(CoreError),
    /// From `pooch-client`.
    Client(pooch_client::ClientError),
}

impl From<CoreError> for Failure {
    fn from(e: CoreError) -> Self {
        Failure::Core(e)
    }
}

struct Ctx {
    data: PathBuf,
    source: DataDirSource,
    community: Option<String>,
    verbose: bool,
}

impl Ctx {
    fn community(&self) -> Result<String, CoreError> {
        pick_community(&self.data, self.community.as_deref())
    }

    fn me_dir(&self) -> Result<PathBuf, CoreError> {
        let hex = self.community()?;
        let dir = paths::me_dir(&self.data, &hex);
        if dir.join("profile.json").exists() {
            Ok(dir)
        } else {
            Err(CoreError::NoProfile(dir))
        }
    }

    async fn session(&self) -> Result<Session, CoreError> {
        let mut s = Session::open(&self.me_dir()?, CONNECT_WAIT).await?;
        s.wait_synced(CONNECT_WAIT).await?;
        devices::tell_core(&s.core);
        Ok(s)
    }
}

async fn run(cli: Cli) -> Result<ExitCode, Failure> {
    let (data, source) =
        paths::resolve_data_dir(cli.data_dir.as_deref()).map_err(CoreError::from)?;
    let ctx = Ctx {
        data,
        source,
        community: cli.community,
        verbose: cli.verbose,
    };
    let client = pooch_client::Client::open(Some(&ctx.data))?.for_a_command();
    let r = run_command(ctx, client.clone(), cli.cmd).await;
    // A command that failed halfway still hangs up properly, or the next
    // one can't connect for a moment.
    client.wait_closed(CLOSE_WAIT).await;
    r
}

async fn run_command(
    ctx: Ctx,
    client: pooch_client::Client,
    cmd: Cmd,
) -> Result<ExitCode, Failure> {
    let which = ctx.community.as_deref();
    Ok(match cmd {
        Cmd::Host(a) => host(&ctx, a).await?,
        Cmd::Join {
            link,
            device_name,
            name,
        } => cmd_join(&ctx, &link, &device_name, name).await?,
        Cmd::Profile {
            name,
            avatar,
            appear_offline,
        } => {
            chat::profile(
                &client,
                which,
                name.as_deref(),
                avatar.as_deref(),
                appear_offline.map(|a| a == "on"),
            )
            .await?
        }
        Cmd::Nickname { who, nickname } => {
            chat::nickname(&client, which, &who, nickname.as_deref()).await?
        }
        Cmd::Verify { who } => who::check(&client, which, &who, who::Answer::Show).await?,
        Cmd::Approval(ApprovalCmd::List { channel }) => {
            chat::approvals(&client, which, &channel).await?
        }
        Cmd::Approval(ApprovalCmd::Approve { channel, id }) => {
            chat::answer(&client, which, &channel, &id, true).await?
        }
        Cmd::Approval(ApprovalCmd::Deny { channel, id }) => {
            chat::answer(&client, which, &channel, &id, false).await?
        }
        Cmd::Channel(ChannelCmd::Topic { channel, topic }) => {
            chat::channel_topic(&client, which, &channel, topic.as_deref()).await?
        }
        Cmd::Channel(ChannelCmd::Restrict {
            channel,
            people,
            yes,
        }) => chat::channel_restrict(&client, which, &channel, Some(&people), yes).await?,
        Cmd::Channel(ChannelCmd::Open { channel }) => {
            chat::channel_restrict(&client, which, &channel, None, true).await?
        }
        Cmd::Agent(AgentCmd::Pause { agent }) => {
            chat::agent_flag(&client, which, &agent, false, true).await?
        }
        Cmd::Agent(AgentCmd::Resume { agent }) => {
            chat::agent_flag(&client, which, &agent, false, false).await?
        }
        Cmd::Agent(AgentCmd::Mute { agent }) => {
            chat::agent_flag(&client, which, &agent, true, true).await?
        }
        Cmd::Agent(AgentCmd::Unmute { agent }) => {
            chat::agent_flag(&client, which, &agent, true, false).await?
        }
        Cmd::Agent(AgentCmd::AllowFiles { agent }) => {
            chat::agent_files(&client, which, &agent, true).await?
        }
        Cmd::Agent(AgentCmd::DenyFiles { agent }) => {
            chat::agent_files(&client, which, &agent, false).await?
        }
        Cmd::SendFile {
            channel,
            files,
            text,
            describe,
            keep_original,
            yes,
        } => {
            let s = files::Send {
                address: &channel,
                files: &files,
                text: &text,
                describe: &describe,
                keep_original,
                yes,
            };
            files::send(&client, which, s).await?
        }
        Cmd::SaveFile { channel, file, to } => {
            files::save(&client, which, &channel, &file, &to).await?
        }
        Cmd::Say { channel, text } => chat::say(&client, which, &channel, &text).await?,
        Cmd::Read {
            channel,
            limit,
            ids,
        } => chat::read(&client, which, &channel, limit, ids).await?,
        Cmd::Search {
            words,
            channel,
            from,
            files,
            limit,
        } => {
            let ask = search::Ask {
                words,
                channel,
                from,
                files,
                limit,
            };
            search::search(&client, which, ask).await?
        }
        Cmd::Files { limit, clear } => search::files(&client, which, limit, clear).await?,
        Cmd::Message(MessageCmd::Delete { channel, id, yes }) => {
            moderation::delete_message(&client, which, &channel, &id, yes).await?
        }
        Cmd::Member(MemberCmd::Remove {
            who,
            links_off,
            yes,
        }) => moderation::remove(&client, which, &who, links_off, yes).await?,
        Cmd::Member(MemberCmd::Ban {
            who,
            delete,
            keep_links,
            yes,
        }) => {
            use pooch_client::DeleteWindow;
            let delete = delete.map(|d| match d.as_str() {
                "hour" => DeleteWindow::Hour,
                "day" => DeleteWindow::Day,
                "week" => DeleteWindow::Week,
                _ => DeleteWindow::All,
            });
            moderation::ban(&client, which, &who, delete, !keep_links, yes).await?
        }
        Cmd::Member(MemberCmd::Unban { who }) => moderation::unban(&client, which, &who).await?,
        Cmd::Member(MemberCmd::Check {
            who,
            matched,
            no_match,
            undo,
        }) => {
            let answer = match (matched, no_match, undo) {
                (true, _, _) => who::Answer::Match,
                (_, true, _) => who::Answer::Differs,
                (_, _, true) => who::Answer::Undo,
                _ => who::Answer::Show,
            };
            who::check(&client, which, &who, answer).await?
        }
        Cmd::Member(MemberCmd::Role { who, role, yes }) => {
            let role = match role.as_str() {
                "admin" => pooch_client::Role::Admin,
                "moderator" => pooch_client::Role::Mod,
                _ => pooch_client::Role::Member,
            };
            moderation::role(&client, which, &who, role, yes).await?
        }
        Cmd::Member(MemberCmd::Banned) => moderation::banned(&client, which).await?,
        Cmd::Member(MemberCmd::LinksOff) => moderation::links_off(&client, which).await?,
        Cmd::Member(MemberCmd::Review { who, decision }) => {
            let uphold = decision.map(|d| d == "uphold");
            moderation::review(&client, which, who.as_deref(), uphold).await?
        }
        Cmd::Moderation(ModerationCmd::Log { limit }) => {
            moderation::log(&client, which, limit).await?
        }
        Cmd::Channel(ChannelCmd::List) => chat::channel_list(&client, which).await?,
        Cmd::Channel(ChannelCmd::Create { name, restricted }) => {
            chat::channel_create(&client, which, &name, restricted).await?
        }
        Cmd::Channel(ChannelCmd::Add {
            channel,
            people,
            yes,
        }) => chat::channel_members(&client, which, &channel, &people, true, yes).await?,
        Cmd::Channel(ChannelCmd::Remove { channel, people }) => {
            chat::channel_members(&client, which, &channel, &people, false, true).await?
        }
        Cmd::Channel(ChannelCmd::Rename { channel, name }) => {
            chat::channel_rename(&client, which, &channel, &name).await?
        }
        Cmd::Dm { people } => chat::dm(&client, which, &people).await?,
        Cmd::Outbox { retry, discard } => chat::outbox(&client, which, retry, discard).await?,
        Cmd::Thread(ThreadCmd::Open {
            channel,
            message,
            title,
        }) => tasks::thread_open(&client, which, &channel, &message, title.as_deref()).await?,
        Cmd::Thread(ThreadCmd::List { channel }) => {
            tasks::thread_list(&client, which, &channel).await?
        }
        Cmd::Task(TaskCmd::Show { task }) => chat::read(&client, which, &task, 50, false).await?,
        Cmd::Task(TaskCmd::Open { channel, title }) => {
            tasks::task_open(&client, which, &channel, &title).await?
        }
        Cmd::Task(TaskCmd::Board { channel, mine }) => {
            tasks::board(&client, which, &channel, mine).await?
        }
        Cmd::Task(cmd) => {
            let (task, change) = cmd.change();
            tasks::task_set(&client, which, &task, change).await?
        }
        Cmd::Members => chat::members(&client, which).await?,
        Cmd::Invite { days, uses } => invite(&ctx, days, uses).await?,
        Cmd::Device(DeviceCmd::List) => devices::list(&client, which).await?,
        Cmd::Device(DeviceCmd::Remove {
            device,
            this_device,
            last_device,
            yes,
        }) => devices::remove(&client, which, &device, this_device, last_device, yes).await?,
        Cmd::Device(DeviceCmd::Add) => device_add(&ctx).await?,
        Cmd::Device(DeviceCmd::Link { code, device_name }) => {
            device_link(&ctx, &code, &device_name).await?
        }
        Cmd::Recovery(RecoveryCmd::Status) => recovery::status(&client, which).await?,
        Cmd::Recovery(RecoveryCmd::Save) => recovery::save(&client, which).await?,
        Cmd::Recovery(RecoveryCmd::Skip { yes }) => recovery::skip(&client, which, yes).await?,
        Cmd::Recovery(RecoveryCmd::Replace) => recovery::replace(&client, which).await?,
        Cmd::Recovery(RecoveryCmd::Review { undo, all }) => {
            recovery::review(&client, which, &undo, all).await?
        }
        Cmd::Recovery(RecoveryCmd::Use {
            address,
            device_name,
            yes,
        }) => {
            let u = recovery::Use {
                address: address.as_deref(),
                device_name: &device_name,
                yes,
            };
            recovery::use_code(&client, which, u).await?
        }
        Cmd::Agent(AgentCmd::Add { name, link }) => agent_add(&ctx, &name, &link).await?,
        Cmd::Mcp { agent } => mcp(&ctx, &agent).await?,
        Cmd::Relay { bind, public_url } => relay(bind, public_url).await?,
        Cmd::Licences => licences::print(),
        Cmd::Doctor {
            fix,
            offline,
            no_port_mapping,
            invite,
        } => doctor(&ctx, fix, offline, no_port_mapping, invite).await?,
    })
}

fn existing_host(ctx: &Ctx) -> Result<Option<PathBuf>, CoreError> {
    let mut hosts = Vec::new();
    for hex in paths::list_communities(&ctx.data)? {
        let dir = paths::host_dir(&ctx.data, &hex);
        if dir.join("profile.json").exists() {
            hosts.push((hex, dir));
        }
    }
    if let Some(want) = &ctx.community {
        let hex = pick_community(&ctx.data, Some(want))?;
        return Ok(hosts.into_iter().find(|(h, _)| *h == hex).map(|(_, d)| d));
    }
    match hosts.len() {
        0 => Ok(None),
        1 => Ok(hosts.pop().map(|(_, d)| d)),
        _ => Err(CoreError::NotFound(
            "You host more than one community; say which with --community.".into(),
        )),
    }
}

/// Your display name: given, asked (an empty answer keeps your key
/// name), or none. Checked against the name rules before anything is
/// created.
fn your_name(given: Option<&str>, interactive: bool) -> Result<Option<String>, CoreError> {
    let raw = match (given, interactive) {
        (Some(n), _) => n.to_string(),
        (None, true) => ui::ask(
            "Your name in the community? (everyone there sees it; Enter to skip)",
            "",
        ),
        (None, false) => String::new(),
    };
    if raw.trim().is_empty() {
        return Ok(None);
    }
    pooch_core::people::check_display_name(&raw).map(Some)
}

fn setup_answers(a: &HostArgs) -> Result<(String, Settings, Option<String>), CoreError> {
    let interactive = !a.yes && std::io::stdin().is_terminal();
    let mut settings = Settings::default();
    let name = match (&a.name, interactive) {
        (Some(n), _) => n.clone(),
        (None, true) => ui::ask("What's the community called?", "My community"),
        (None, false) => "My community".into(),
    };
    let owner_name = your_name(a.your_name.as_deref(), interactive)?;
    settings.history = match (&a.history, interactive) {
        (Some(h), _) => h.replace('-', "_"),
        (None, true) => {
            if ui::ask_yes(
                "Can new members read messages from before they joined?",
                true,
            ) {
                "everything".into()
            } else {
                "from_join".into()
            }
        }
        (None, false) => "everything".into(),
    };
    settings.mode = match (&a.mode, interactive) {
        (Some(m), _) => m.clone(),
        (None, true) => {
            let m = ui::ask(
                "Direct (fast; the host can see members' internet addresses) or Private (hides them)?",
                "direct",
            );
            m.trim().to_ascii_lowercase()
        }
        (None, false) => "direct".into(),
    };
    if settings.mode.starts_with('p') {
        return Err(CoreError::NotYet(
            "Private mode is coming later. For now, communities are Direct: run `pooch host` again and choose Direct.",
        ));
    }
    settings.mode = "direct".into();
    if !interactive && !a.yes {
        eprintln!("(No terminal to ask questions on, so Pooch used the defaults.)");
    }
    Ok((name, settings, owner_name))
}

fn first_link(link: &str) {
    println!("Invite people with this link (works for 7 days):\n\n  {link}\n");
    ui::print_qr(link);
}

/// What was asked for that an existing community can't take any more.
fn only_for_a_new_one(a: &HostArgs) -> Vec<&'static str> {
    [
        (a.name.is_some(), "--name"),
        (a.history.is_some(), "--history"),
        (a.mode.is_some(), "--mode"),
        (a.local, "--local"),
        (a.backup_relay.is_some(), "--backup-relay"),
        (a.your_name.is_some(), "--your-name"),
        (a.relay_port != 0, "--relay-port"),
        (a.quic_port != 0, "--quic-port"),
    ]
    .into_iter()
    .filter_map(|(given, name)| given.then_some(name))
    .collect()
}

async fn host(ctx: &Ctx, a: HostArgs) -> Result<ExitCode, CoreError> {
    let public_address = match a.public_address.as_deref() {
        None => None,
        Some(t) if t.trim().eq_ignore_ascii_case("none") => Some(None),
        Some(t) => Some(Some(pooch_core::reach::public_address(t)?)),
    };
    let host_dir = match existing_host(ctx)? {
        Some(d) => {
            let ignored = only_for_a_new_one(&a);
            if !ignored.is_empty() {
                println!(
                    "Ignored: {}. This community exists already, and that can only be chosen when a community is started.",
                    ignored.join(", ")
                );
            }
            d
        }
        None => {
            let (name, settings, owner_name) = setup_answers(&a)?;
            let bind_ip: IpAddr = if a.local {
                Ipv4Addr::LOCALHOST.into()
            } else {
                Ipv4Addr::UNSPECIFIED.into()
            };
            let created = create_community(
                &ctx.data,
                &HostSetup {
                    name: name.clone(),
                    settings,
                    bind_ip,
                    relay_port: a.relay_port,
                    quic_port: a.quic_port,
                    port_mapping: !a.no_port_mapping,
                    backup_relay: a.backup_relay.clone(),
                    device_name: "this computer".into(),
                    owner_name,
                },
            )?;
            println!("Created {name}.");
            created.host_dir
        }
    };
    println!("Starting the community server…");
    let mut running = start_host(
        &host_dir,
        HostStart {
            port_mapping: a.no_port_mapping.then_some(false),
            tunnel_requested: a.tunnel,
            mapping_wait: None,
            lan: None,
            router: None,
            public_address,
        },
    )
    .await?;
    let mut limits = running.status().await?;
    if a.max_file.is_some() || a.max_storage.is_some() {
        if let Some(mb) = a.max_file {
            limits.file_limits.max_file = mb.saturating_mul(1 << 20);
        }
        if let Some(gb) = a.max_storage {
            limits.file_limits.max_total = gb.saturating_mul(1 << 30);
        }
        if let Err(e) = running.set_file_limits(limits.file_limits).await {
            running.stop().await?;
            return Err(e);
        }
    }
    println!("\n{}", running.reach.borrow().summary());
    if let Some(action) = running.reach.borrow().action() {
        println!("  → {action}");
    }
    {
        let r = running.reach.borrow();
        if r.case != pooch_core::reach::Case::Loopback {
            println!(
                "People come in by two ports: {} (TCP) and {} (UDP). A firewall on this computer may keep them out.",
                r.relay_port, r.quic_port
            );
            let (_, lines) =
                pooch_core::firewall::here(r.relay_port, r.quic_port, r.router_silent());
            if !lines.is_empty() {
                println!("  → ufw is installed here. If people can't connect, type:");
                for l in lines {
                    println!("      {l}");
                }
            }
        }
    }
    println!(
        "Files: up to {} each; {} of {} used.",
        pooch_files::size_words(limits.file_limits.max_file),
        pooch_files::size_words(limits.files_used),
        pooch_files::size_words(limits.file_limits.max_total)
    );
    println!();
    if a.tunnel {
        println!(
            "Tunnels aren't built yet. When they are, they'll be opt-in, because the tunnel company would see who connects. For now, a member with a server can run `pooch relay`.\n"
        );
    }
    if running.needs_code {
        println!(
            "Nobody can be invited yet: first save your recovery code. Without it, losing this computer could leave the community without an owner for good."
        );
        // Here if somebody is watching. It needs the running server: only
        // that knows the address to write down.
        let hex = host_dir.parent().and_then(|d| d.file_name()?.to_str());
        if !a.yes
            && std::io::stdin().is_terminal()
            && let Ok(client) = pooch_client::Client::open(Some(&ctx.data))
        {
            if let Err(e) = recovery::save(&client, hex).await {
                ui::print_error(&e, ctx.verbose);
            }
        } else {
            println!(
                "  → Run `pooch recovery save` in another window. The invite link appears here after that.\n"
            );
        }
    } else {
        first_link(&running.link);
    }
    println!("You're already a member on this computer: try `pooch say general hello`.");
    println!("Keep this running. Press Ctrl+C to stop.\n");
    let deadline = a
        .run_for
        .map(|s| tokio::time::Instant::now() + Duration::from_secs(s));
    loop {
        let sleep = async {
            match deadline {
                Some(d) => tokio::time::sleep_until(d).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            _ = tokio::signal::ctrl_c() => break,
            _ = sleep => break,
            ev = running.events.recv() => match ev {
                Some(HostEvent::Joined { identity, agent }) => println!(
                    "{} {} joined.",
                    if agent { "An agent" } else { "Someone new" },
                    ui::short(&identity)
                ),
                Some(HostEvent::Connected { identity }) => {
                    if ctx.verbose {
                        println!("{} connected.", ui::short(&identity));
                    }
                }
                Some(HostEvent::Refused { code }) => println!("Turned someone away ({code})."),
                Some(HostEvent::InviteCreated) => println!("A member made an invite link."),
                Some(HostEvent::InvitesRevoked { by, count }) => println!(
                    "{} turned off {count} open invite link(s). The link above no longer works: make a new one with `pooch invite`.",
                    ui::short(&by)
                ),
                Some(HostEvent::PutOut { identity, why }) => println!(
                    "{} {}.",
                    ui::short(&identity),
                    match why {
                        Ended::Removed => "was removed and disconnected",
                        Ended::Banned => "was banned and disconnected",
                        Ended::AgentStopped => "(an agent) stopped: the person who runs it is gone",
                        Ended::DeviceRemoved => "had one of their devices removed; it was disconnected",
                        Ended::Recovered => "used their recovery code; an earlier device was disconnected",
                    }
                ),
                Some(HostEvent::Recovered { identity }) => println!(
                    "{} got their account back with their recovery code.",
                    ui::short(&identity)
                ),
                Some(HostEvent::RemovalUnread { identity }) => println!(
                    "{}'s app wanted to remove one of their devices with something that can't be read. Ignored.",
                    ui::short(&identity)
                ),
                Some(HostEvent::PutBack) => println!(
                    "This server's data was put back to an earlier state, and entries are missing. Until they are back, removals of devices and recoveries aren't fully checked, and messages aren't confirmed. The entries come from members' devices as they connect."
                ),
                Some(HostEvent::Moved { to }) => println!(
                    "People now reach this community another way. {to} Whoever is connected was told. Somebody who can't connect any more needs a new link: `pooch invite`."
                ),
                Some(HostEvent::HistoryBack) => println!(
                    "The missing entries are back. Everything is checked again."
                ),
                Some(HostEvent::AtLimit {
                    identity,
                    name,
                    device,
                }) => println!("{}", ui::at_limit(&identity, name.as_deref(), &device.0)),
                Some(HostEvent::MailFlood { identity, name }) => {
                    println!("{}", ui::mail_flood(&identity, name.as_deref()));
                }
                Some(HostEvent::MailFilling { percent }) => println!(
                    "{percent} % of the room for private messages that wait on this server is used. They go when people's devices fetch them, or after about 90 days. If somebody here fills it on purpose, this server tells you who."
                ),
                Some(HostEvent::MailDamaged { aside: true, .. }) => println!(
                    "The file with the private messages that wait on this server was damaged. It was set aside as mailbox.slots.damaged, and a new one was begun. People's apps send again what they still have."
                ),
                Some(HostEvent::MailDamaged { pieces, .. }) => println!(
                    "{pieces} piece(s) of private messages that waited on this server can't be read. That can happen when the power goes. If you see it often, check the disk."
                ),
                Some(HostEvent::NoRoom { most }) => println!("{}", ui::no_room(&most)),
                Some(HostEvent::OwnerCodeSaved) => {
                    println!("The recovery code is saved.\n");
                    first_link(&running.create_invite(7 * 86_400, None).await?);
                }
                None => break,
            },
        }
    }
    println!("Stopping…");
    running.stop().await?;
    println!("Stopped. Everything is saved; run `pooch host` to start again.");
    Ok(ExitCode::SUCCESS)
}

async fn cmd_join(
    ctx: &Ctx,
    link: &str,
    device_name: &str,
    name: Option<String>,
) -> Result<ExitCode, CoreError> {
    let hex = pooch_core::net::community_of_link(link)?.to_hex();
    let is_in = paths::me_dir(&ctx.data, &hex).join("profile.json").exists();
    let my_name = your_name(name.as_deref(), !is_in && std::io::stdin().is_terminal())?;
    let start = Instant::now();
    println!(
        "{}",
        if is_in {
            "You were in this community already. Looking for it at the link's address…"
        } else {
            "Joining…"
        }
    );
    let mut s = join(
        &ctx.data,
        link,
        JoinAs::Person {
            device_name: device_name.into(),
        },
        CONNECT_WAIT,
    )
    .await?;
    if let Some(n) = &my_name
        && !s.was_in
    {
        s.core.set_name_soon(n)?;
    }
    s.wait_synced(CONNECT_WAIT).await?;
    // Only somebody who comes back could have missed something.
    devices::tell_core(&s.core);
    let took = start.elapsed();
    let name = s.core.profile().config.community_name.clone();
    if s.was_in {
        println!(
            "You're connected to {name}. Only the host's address was taken from the link: you're still the same member, and the invite wasn't used."
        );
        s.close().await;
        return Ok(ExitCode::SUCCESS);
    }
    println!("You're in {name}! (took {:.1} s)", took.as_secs_f64());
    let me = s.core.identity();
    println!(
        "Others see you as {}.{}\n",
        s.core.label(&me),
        if my_name.is_none() {
            " Pick a name with `pooch profile --name \"Your Name\"`."
        } else {
            ""
        }
    );
    if let Ok(general) = s.core.channel("general") {
        // Our encryption keys arrive just after the Welcome; without them
        // the history shows as hidden.
        let _ = s.wait_can_post(general, KEYS_WAIT).await;
        ui::print_log(&s.core, &general, 5);
    }
    println!("\nPost with: pooch say general \"hello\"");
    if s.core.code_status()? == pooch_core::recovery::CodeStatus::Waiting {
        println!(
            "Save your recovery code with `pooch recovery save`: it brings your account back if you lose this device. (Don't want one? `pooch recovery skip`.)"
        );
    }
    s.close().await;
    Ok(ExitCode::SUCCESS)
}

/// How long a command waits for current encryption keys before posting.
const KEYS_WAIT: Duration = Duration::from_secs(20);

async fn invite(ctx: &Ctx, days: u64, uses: Option<u32>) -> Result<ExitCode, CoreError> {
    let mut s = Session::open(&ctx.me_dir()?, CONNECT_WAIT).await?;
    let made = s
        .create_invite(days.clamp(1, 30) * 86_400, uses, CONNECT_WAIT)
        .await;
    let link = match made {
        Ok(l) => l,
        Err(e) => {
            // Hang up first, or the next command (such as saving the
            // recovery code, if that is what's missing) can't connect.
            s.close().await;
            return Err(e);
        }
    };
    devices::tell_core(&s.core);
    println!("Invite link (works for {days} days):\n\n  {link}\n");
    ui::print_qr(&link);
    s.close().await;
    Ok(ExitCode::SUCCESS)
}

async fn device_add(ctx: &Ctx) -> Result<ExitCode, CoreError> {
    let report = pooch_core::device::device_add(
        &ctx.data,
        pooch_core::device::PAIR_WAIT,
        |shown| {
            println!("On your new device, run:\n\n  pooch device link {}\n", shown.code);
            println!("or scan this:\n");
            ui::print_qr(&shown.qr);
            println!("Waiting for the new device (up to 10 minutes)…");
        },
        |device_name, emoji| {
            println!("\n\"{device_name}\" wants to join as you. Check that both screens show:\n\n  {emoji}\n");
            ui::ask_yes("Do they match?", false)
        },
    )
    .await?;
    for name in &report.changed {
        eprintln!("Your devices in {name} changed since you last looked. See `pooch device list`.");
    }
    println!(
        "Added \"{}\" to {}.",
        report.device_name,
        report.communities.join(", ")
    );
    Ok(ExitCode::SUCCESS)
}

async fn device_link(ctx: &Ctx, code: &str, device_name: &str) -> Result<ExitCode, CoreError> {
    let report = pooch_core::device::device_link(
        &ctx.data,
        code,
        device_name,
        |emoji| {
            println!(
                "Check that the other device shows the same:\n\n  {emoji}\n\nthen confirm there."
            )
        },
        pooch_core::device::PAIR_WAIT,
    )
    .await?;
    println!(
        "This device is now you, in {}.",
        report.communities.join(", ")
    );
    Ok(ExitCode::SUCCESS)
}

async fn agent_add(ctx: &Ctx, name: &str, link: &str) -> Result<ExitCode, CoreError> {
    let me = ctx.me_dir()?;
    let owner = identity_of(&me)?;
    let mut agent = join(
        &ctx.data,
        link,
        JoinAs::Agent {
            name: name.into(),
            owner,
        },
        CONNECT_WAIT,
    )
    .await?;
    if agent.was_in {
        agent.close().await;
        println!(
            "Agent \"{name}\" is in already, and can connect. Only the host's address was taken from the link."
        );
        return Ok(ExitCode::SUCCESS);
    }
    agent.wait_synced(CONNECT_WAIT).await?;
    let agent_id = agent.core.identity();
    let mut s = ctx.session().await?;
    s.wait(CONNECT_WAIT, "your profile to see the agent join", |c| {
        c.store().membership().state().is_member(&agent_id)
    })
    .await?;
    let cert = s.core.certify_agent(agent_id, name)?;
    s.wait_acked(cert, CONNECT_WAIT).await?;
    s.close().await;
    agent
        .wait(CONNECT_WAIT, "the agent's approval to arrive", |c| {
            c.store()
                .membership()
                .state()
                .agents
                .contains_key(&c.identity())
        })
        .await?;
    agent.close().await;
    println!(
        "Agent \"{name}\" is in, acting for you. It can post in every channel, can't read history from before it joined, and takes requests only from you."
    );
    println!(
        "\nTo connect an agent framework, have it run:\n\n  pooch{} mcp --agent {name}\n",
        data_flag(ctx)
    );
    Ok(ExitCode::SUCCESS)
}

fn data_flag(ctx: &Ctx) -> String {
    match ctx.source {
        DataDirSource::Flag => format!(" --data-dir {}", ctx.data.display()),
        _ => String::new(),
    }
}

async fn mcp(ctx: &Ctx, agent: &str) -> Result<ExitCode, CoreError> {
    let hex = ctx.community()?;
    let dir = paths::agent_dir(&ctx.data, &hex, agent);
    if !dir.join("profile.json").exists() {
        return Err(CoreError::NoProfile(dir));
    }
    // stdout belongs to MCP from here on; messages go to stderr.
    let mut s = Session::open(&dir, CONNECT_WAIT).await?;
    if s.wait_synced(CONNECT_WAIT).await.is_err() {
        eprintln!("pooch mcp: the community isn't answering; serving what's saved.");
    }
    pooch_mcp::serve_stdio(s).await?;
    Ok(ExitCode::SUCCESS)
}

async fn relay(
    bind: std::net::SocketAddr,
    public_url: Option<String>,
) -> Result<ExitCode, CoreError> {
    run_backup_relay(
        bind,
        public_url,
        async {
            let _ = tokio::signal::ctrl_c().await;
        },
        |url| {
            println!("Backup relay running at {url}.\nThe host starts with: pooch host --backup-relay {url}\nPress Ctrl+C to stop.");
        },
    )
    .await?;
    Ok(ExitCode::SUCCESS)
}

async fn doctor(
    ctx: &Ctx,
    fix: bool,
    offline: bool,
    no_port_mapping: bool,
    invite: bool,
) -> Result<ExitCode, CoreError> {
    let facts = gather(&DoctorOptions {
        data: ctx.data.clone(),
        source: ctx.source,
        check_server: !offline,
        port_mapping: !offline && !no_port_mapping,
        tunnel: false,
        fix,
        make_invite: invite && !offline,
    })
    .await;
    let findings = pooch_doctor::diagnose(&facts);
    print!("{}", pooch_doctor::render(&findings, ctx.verbose));
    let problems = findings
        .iter()
        .any(|f| f.level == pooch_doctor::Level::Problem);
    Ok(if problems {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    })
}
