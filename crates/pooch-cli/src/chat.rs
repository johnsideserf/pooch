//! The chat commands, on the `pooch-client` API (spike 5): `say`, `read`,
//! `channel …`, `dm`, `outbox …` and task changes. Posting never fails for
//! being offline: it queues, says so, and goes out the next time a `pooch`
//! command runs while connected.

use std::collections::BTreeMap;
use std::process::ExitCode;
use std::time::Duration;

use pooch_client::{
    ApprovalInfo, ApprovalStatus, ChannelInfo, ChannelKind, Client, ClientError, Community,
    ConnectionStatus, MessageItem, MessagePage, OutboxEntry, OutboxKind, OutboxStatus, Presence,
    PrivateDo, PrivateMark, Standing,
};

use crate::Failure;

/// How long a command waits to catch up once the server has answered.
/// If it doesn't answer at all, the command gives up after the client's
/// first try (about 2 s for a host that usually answers quickly) and
/// works from what's saved.
const CONNECT_WAIT: Duration = Duration::from_secs(15);
/// How long `say` waits for the community to confirm a post.
pub const CONFIRM_WAIT: Duration = Duration::from_secs(20);

/// An open community and whether it's connected.
pub struct Open {
    /// The community.
    pub c: Community,
    /// Connected and caught up.
    pub online: bool,
}

/// Opens the community and waits briefly for the connection. If the
/// server can't be reached, the rest of the command works offline: nothing
/// is sent behind its back, so "Queued" stays true until the next command.
/// If your devices changed since you last looked, one line on stderr says
/// so (spike 16).
pub async fn open(client: &Client, which: Option<&str>) -> Result<Open, Failure> {
    let o = open_quietly(client, which).await?;
    crate::devices::tell(&o.c).await;
    Ok(o)
}

/// [`open`] without that line, for the command that shows the devices.
pub async fn open_quietly(client: &Client, which: Option<&str>) -> Result<Open, Failure> {
    let c = client.open_community(which).await?;
    let online = c.wait_online(CONNECT_WAIT).await?;
    if let ConnectionStatus::Ended { message, .. } = c.connection().await? {
        println!("{message}\n(What's saved on this computer stays readable.)\n");
    } else if !online {
        c.set_offline(true).await?;
        println!(
            "(Can't reach the community right now: working from what's saved on this computer.)"
        );
    }
    Ok(Open { c, online })
}

/// The time of day of a message (UTC).
pub fn clock(ts_ms: u64) -> String {
    let secs = ts_ms / 1000;
    let day = secs % 86_400;
    format!("{:02}:{:02} UTC", day / 3600, (day % 3600) / 60)
}

/// Where a post went, in plain words; with the item number for
/// `pooch outbox`.
pub fn report(e: &OutboxEntry, what: &str) {
    match &e.status {
        OutboxStatus::Delivered { .. } => println!("{what}."),
        OutboxStatus::Sent { .. } => println!(
            "{what} from this computer; the community hasn't confirmed it yet. It will be, the next time you're connected."
        ),
        OutboxStatus::Sending { waiting } => println!(
            "Queued ({waiting}). Pooch sends it the next time you run a pooch command while connected. See `pooch outbox` (item {}).",
            e.item
        ),
        OutboxStatus::NotSent { reason } => println!(
            "Not sent: {reason}\n  → Try again with `pooch outbox --retry {}` or drop it with `pooch outbox --discard {}`.",
            e.item, e.item
        ),
        OutboxStatus::Discarded => println!("Discarded."),
    }
}

/// The DM for an `@…` address, started if needed; else the address.
pub async fn target(o: &Open, address: &str) -> Result<String, Failure> {
    if !address.trim().starts_with('@') {
        return Ok(address.to_string());
    }
    let existed = o.c.channels().await?;
    let dm = o.c.open_dm(&[address.to_string()]).await?;
    if !existed.iter().any(|ch| ch.id == dm.id) {
        println!("Started a DM with {}.", dm.label);
    }
    Ok(dm.id)
}

/// `pooch say`.
pub async fn say(
    client: &Client,
    which: Option<&str>,
    address: &str,
    text: &str,
) -> Result<ExitCode, Failure> {
    let o = open(client, which).await?;
    let log = target(&o, address).await?;
    let q = o.c.send(&log, text, None).await?;
    let wait = if o.online {
        CONFIRM_WAIT
    } else {
        Duration::ZERO
    };
    let status = o.c.wait_sent(q.item, wait).await?;
    report(&OutboxEntry { status, ..q }, "Sent");
    o.c.close().await;
    Ok(ExitCode::SUCCESS)
}

/// Under a private message: where it stands, if that isn't simply "sent".
fn print_mark(p: &PrivateMark, m: &MessageItem, at: &str) {
    let id = &m.id[..12];
    let say = |s: &Standing, what: &str| match s {
        Standing::Sent => {}
        Standing::Sending { waiting } if waiting.is_empty() => println!("        ({what}sending…)"),
        Standing::Sending { waiting } => println!("        ({what}sending… {waiting})"),
        Standing::NotSent { reason } => {
            println!("        ({what}not sent: {reason})");
            println!("        → Try again: pooch message retry {at} {id}");
        }
    };
    if let Some(s) = &p.state {
        say(s, "");
    }
    if let Some(s) = &p.change {
        say(s, "your change: ");
    }
    if let Some(note) = p.note.as_ref().filter(|_| !m.text.is_empty()) {
        println!("        ({note})");
    }
    if let Some(w) = &p.warning {
        println!("        ⚠ {w}");
    }
}

/// What happened to private messages, if anything did. It is said once.
async fn private_news(o: &Open) -> Result<(), Failure> {
    let notes = o.c.private_notes().await?;
    if let Some(t) = &notes.trouble {
        println!("{}\n  → {}", t.message, t.action);
        if t.can_start_anew {
            println!("    To start anew: pooch dm --start-anew");
        }
    }
    for line in &notes.lines {
        println!("({line})");
    }
    if !notes.lines.is_empty() && notes.trouble.is_none() {
        o.c.private_do(PrivateDo::Read { channel: None }).await?;
    }
    Ok(())
}

/// `pooch dm --start-anew`.
pub async fn start_anew(client: &Client, which: Option<&str>) -> Result<ExitCode, Failure> {
    let o = open(client, which).await?;
    o.c.private_do(PrivateDo::StartAnew).await?;
    println!(
        "Done. What could still be read is here, and the damaged files are beside it, in this community's folder."
    );
    o.c.close().await;
    Ok(ExitCode::SUCCESS)
}

/// `pooch message retry`.
pub async fn retry_message(
    client: &Client,
    which: Option<&str>,
    address: &str,
    id: &str,
) -> Result<ExitCode, Failure> {
    let o = open(client, which).await?;
    let (channel, message) = (address.to_string(), id.to_string());
    o.c.private_do(PrivateDo::Retry { channel, message })
        .await?;
    println!("Pooch tries again. `pooch read {address}` shows where it stands.");
    o.c.close().await;
    Ok(ExitCode::SUCCESS)
}

fn print_page(p: &MessagePage, ids: bool) {
    let page = p;
    if let Some(t) = p.thread.as_ref().and_then(|t| t.task.as_ref()) {
        println!(
            "Task: {}, assigned to {}{}",
            t.status,
            t.assignee
                .as_ref()
                .map(|a| a.name.as_str())
                .unwrap_or("nobody"),
            t.due
                .as_ref()
                .map(|d| format!(", due {d}"))
                .unwrap_or_default()
        );
    }
    if p.hidden > 0 {
        println!(
            "({} message(s) can't be shown: this device doesn't have the keys for them.)",
            p.hidden
        );
    }
    let names: BTreeMap<&str, &str> = p
        .messages
        .iter()
        .map(|m| (m.id.as_str(), m.author.name.as_str()))
        .collect();
    let mut shown = 0;
    let first_ts = p.messages.first().map(|m| m.ts).unwrap_or(0);
    let mut cards = p
        .approvals
        .iter()
        .filter(|a| !p.more_before || a.ts >= first_ts)
        .peekable();
    for m in &p.messages {
        // What its author deleted just isn't there; what a moderator
        // removed says so (spike 10).
        if m.deleted && m.removed_by.is_none() {
            continue;
        }
        while let Some(a) = cards.next_if(|a| a.ts <= m.ts) {
            println!("{}", approval_line(a));
        }
        shown += 1;
        if m.removed_by.is_some() {
            println!(
                "[{}] {}: (removed by a moderator)",
                clock(m.ts),
                m.author.name
            );
            continue;
        }
        let mark = m.private.as_ref();
        let note = mark.and_then(|p| p.note.as_ref());
        let text = match note {
            Some(note) if m.text.is_empty() => format!("({note})"),
            _ => m.text.clone(),
        };
        let mut line = format!("[{}] {}: {text}", clock(m.ts), m.author.name);
        if ids {
            line = format!("{} {line}", &m.id[..12]);
        }
        if m.edited {
            line.push_str(" (edited)");
        }
        if m.pending {
            line.push_str(" (pending)");
        }
        if let Some(r) = &m.reply_to {
            let who = names
                .get(r.as_str())
                .copied()
                .unwrap_or("an earlier message");
            line = format!("{line}  ↪ replying to {who}");
        }
        println!("{line}");
        if let Some(p) = mark {
            print_mark(p, m, &format!("dm-{}", &page.channel.id[..8]));
        }
        for f in &m.files {
            println!("        {}", crate::files::line(&m.id, f));
        }
        if let Some(note) = &m.files_note {
            println!("        📎 {note}");
        }
        for r in &m.reactions {
            println!("        {} {}", r.emoji, r.by.len());
        }
        for t in &m.trust {
            if t.tag != pooch_client::TrustTag::OwnerVerified || !m.mine {
                println!("        ({} sees: {})", t.agent.name, t.words);
            }
        }
    }
    for a in cards {
        shown += 1;
        println!("{}", approval_line(a));
    }
    for e in &p.pending {
        let text = crate::files::with_files(e);
        match &e.status {
            OutboxStatus::NotSent { reason } => println!(
                "[not sent] you: {text}  ({reason} `pooch outbox --retry {}`)",
                e.item
            ),
            OutboxStatus::Sending { waiting } if e.kind == OutboxKind::Message => {
                println!("[sending…] you: {text}  ({waiting})")
            }
            _ => {}
        }
    }
    if shown == 0 && p.pending.is_empty() {
        println!("(no messages yet)");
    }
    let threads: Vec<&str> = p
        .messages
        .iter()
        .flat_map(|m| m.threads.iter().map(|t| t.title.as_str()))
        .collect();
    if !threads.is_empty() {
        println!("\nThreads here (read one with `pooch read \"<title>\"`):");
        for t in threads {
            println!("  • {t}");
        }
    }
}

/// `pooch read`.
pub async fn read(
    client: &Client,
    which: Option<&str>,
    address: &str,
    limit: usize,
    ids: bool,
) -> Result<ExitCode, Failure> {
    let o = open(client, which).await?;
    let page = o.c.messages(address, None, limit).await?;
    if page.channel.topic.is_empty() {
        println!("{}", page.channel.label);
    } else {
        println!("{} — {}", page.channel.label, page.channel.topic);
    }
    if let Some(p) = &page.channel.private {
        private_news(&o).await?;
        for line in p.missing.iter().chain(&p.notes).chain(&p.cant_write) {
            println!("({line})");
        }
        if p.missing.is_some() {
            let channel = Some(page.channel.id.clone());
            o.c.private_do(PrivateDo::Read { channel }).await?;
        }
    }
    print_page(&page, ids);
    if page.approvals.iter().any(|a| a.you_can_answer) {
        println!(
            "\nAn agent is waiting for your answer: `pooch approval approve {address} <id>` or `pooch approval deny {address} <id>`."
        );
    }
    o.c.close().await;
    Ok(ExitCode::SUCCESS)
}

fn kind_words(ch: &ChannelInfo) -> String {
    match ch.kind {
        ChannelKind::Open => "open to everyone".into(),
        ChannelKind::Restricted => format!(
            "restricted: {}",
            ch.members
                .iter()
                .map(|m| m.name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ),
        ChannelKind::Dm => "DM".into(),
        ChannelKind::Thread => "task".into(),
    }
}

/// After a membership change: wait for it to reach the server, or say
/// it will later.
pub async fn settle(o: Open) {
    if !o.online
        || !o
            .c
            .wait_synced(Duration::from_secs(10))
            .await
            .unwrap_or(false)
    {
        println!(
            "(Saved on this computer; it reaches the community the next time you're connected.)"
        );
    }
    o.c.close().await;
}

/// `pooch channel list`.
pub async fn channel_list(client: &Client, which: Option<&str>) -> Result<ExitCode, Failure> {
    let o = open(client, which).await?;
    let list = o.c.channels().await?;
    let width = list
        .iter()
        .map(|c| c.label.chars().count())
        .max()
        .unwrap_or(0)
        .max(20);
    for ch in list {
        let id = if ch.kind == ChannelKind::Dm {
            format!("  (dm-{})", &ch.id[..8])
        } else {
            String::new()
        };
        println!("  {:<width$}  {}{id}", ch.label, kind_words(&ch));
        if !ch.topic.is_empty() {
            println!("  {:<width$}    topic: {}", "", ch.topic);
        }
    }
    private_news(&o).await?;
    o.c.close().await;
    Ok(ExitCode::SUCCESS)
}

/// `pooch channel create`.
pub async fn channel_create(
    client: &Client,
    which: Option<&str>,
    name: &str,
    restricted: bool,
) -> Result<ExitCode, Failure> {
    let o = open(client, which).await?;
    let ch = o.c.create_channel(name, restricted).await?;
    if restricted {
        println!(
            "Created {} (restricted: only you for now). Only the people in this channel and whoever runs the server can read it. Add people with `pooch channel add {} <member>`.",
            ch.label, ch.name
        );
    } else {
        println!("Created {}, open to everyone.", ch.label);
    }
    settle(o).await;
    Ok(ExitCode::SUCCESS)
}

/// `pooch channel add` / `remove`.
pub async fn channel_members(
    client: &Client,
    which: Option<&str>,
    channel: &str,
    people: &[String],
    add: bool,
    yes: bool,
) -> Result<ExitCode, Failure> {
    let o = open(client, which).await?;
    if add && !crate::who::sure_about(&o, people, yes).await? {
        return crate::moderation::nothing(o).await;
    }
    let ch = if add {
        o.c.set_channel_members(channel, people, &[]).await?
    } else {
        o.c.set_channel_members(channel, &[], people).await?
    };
    println!("{} is now {}.", ch.label, kind_words(&ch));
    if !add {
        println!("Pooch makes new keys without them before anyone posts there again.");
    }
    settle(o).await;
    Ok(ExitCode::SUCCESS)
}

/// `pooch channel rename`.
pub async fn channel_rename(
    client: &Client,
    which: Option<&str>,
    channel: &str,
    name: &str,
) -> Result<ExitCode, Failure> {
    let o = open(client, which).await?;
    let ch = o.c.rename_channel(channel, name).await?;
    println!("Renamed to {}. Its messages stay.", ch.label);
    settle(o).await;
    Ok(ExitCode::SUCCESS)
}

/// Under a conversation that an agent is in.
const AGENT_IN_IT: &str = "Whoever runs the agent can read along, and other members can see that this conversation exists.";

/// `pooch dm`.
pub async fn dm(
    client: &Client,
    which: Option<&str>,
    people: &[String],
) -> Result<ExitCode, Failure> {
    let o = open(client, which).await?;
    let before = o.c.channels().await?;
    let ch = o.c.open_dm(people).await?;
    crate::who::warn(&o, &ch.members).await?;
    if before.iter().any(|c| c.id == ch.id) {
        println!("You already have a DM with {}.", ch.label);
    } else {
        println!(
            "Started a DM with {}. Only the people in this conversation can read it.",
            ch.label
        );
    }
    if pooch_client::private_messages() && ch.private.is_none() {
        println!("{AGENT_IN_IT}");
    }
    let addr = ch.label.replace(", ", ",");
    println!("Post with: pooch say {addr} \"hi\"   Read with: pooch read {addr}");
    settle(o).await;
    Ok(ExitCode::SUCCESS)
}

/// Waits briefly for the server's list of who's around (it comes right
/// after connecting).
async fn presence_list(o: &Open) -> Result<(), Failure> {
    if !o.online || o.c.appears_offline().await? {
        return Ok(());
    }
    let me = o.c.me().await?.person.id;
    for _ in 0..40 {
        if o.c.presence().await?.iter().any(|p| p.id == me) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    Ok(())
}

fn presence_words(p: Presence) -> &'static str {
    match p {
        Presence::Online => "online",
        Presence::Idle => "idle",
        Presence::Offline => "offline",
    }
}

/// `pooch members`: names, key badges, roles, who's around, agents'
/// owners and whether they're paused or muted.
pub async fn members(client: &Client, which: Option<&str>) -> Result<ExitCode, Failure> {
    let o = open(client, which).await?;
    presence_list(&o).await?;
    let hidden = o.c.appears_offline().await?;
    let list = o.c.members().await?;
    let width = list
        .iter()
        .map(|m| m.person.name.chars().count())
        .max()
        .unwrap_or(0)
        .clamp(16, 40);
    for m in &list {
        let role = match m.role {
            pooch_client::Role::Owner => "owner",
            pooch_client::Role::Admin => "admin",
            pooch_client::Role::Mod => "moderator",
            pooch_client::Role::Member => "member",
            pooch_client::Role::Removed => continue,
        };
        let mut extra = Vec::new();
        if let Some(o) = &m.agent_owner {
            extra.push(format!("agent run by {}", o.name));
        }
        if m.stopped {
            extra.push("stopped: that person isn't in the community any more".into());
        }
        if m.paused {
            extra.push("paused by its owner".into());
        }
        if m.muted {
            extra.push("muted by an admin".into());
        }
        if m.nickname.is_some() {
            extra.push(format!("your nickname; they're {}", m.handle));
        }
        extra.extend(crate::who::notes(m));
        if m.lookalike && !m.is_you {
            extra.push("somebody else's name looks the same: go by the ID".into());
        }
        let presence = if m.is_you && hidden {
            "appearing offline"
        } else {
            presence_words(m.presence)
        };
        let id = if m.lookalike {
            &m.person.long_id
        } else {
            &m.person.key_name
        };
        let key = if m.person.name.contains(id) || m.is_you {
            String::new()
        } else {
            format!(" [{id}]")
        };
        println!(
            "  {} {:<width$} {:<9} {role}{key}{}",
            m.person.badge.emoji,
            m.person.name,
            presence,
            if extra.is_empty() {
                String::new()
            } else {
                format!(" ({})", extra.join("; "))
            }
        );
    }
    if !o.online {
        println!("\n(Offline: Pooch can't tell who's around right now.)");
    }
    println!(
        "\nName someone in a command by the name shown (if only one member has it) or the ID in brackets, e.g. `pooch dm member-3fa2c1`. The badge is made from their identity, so people with the same name nearly always have different ones, but somebody determined can copy one. To be sure who somebody is, compare numbers: `pooch member check <who>`."
    );
    o.c.close().await;
    Ok(ExitCode::SUCCESS)
}

/// `pooch profile`: show, or set your name, avatar and "appear offline".
pub async fn profile(
    client: &Client,
    which: Option<&str>,
    name: Option<&str>,
    avatar: Option<&str>,
    appear_offline: Option<bool>,
) -> Result<ExitCode, Failure> {
    let o = open(client, which).await?;
    let mut changed = false;
    if name.is_some() || avatar.is_some() {
        let me = o.c.me().await?;
        let name = name
            .map(str::to_string)
            .or(me.profile_name.clone())
            .unwrap_or_default();
        let avatar = avatar.or(me.avatar.as_deref()).filter(|a| !a.is_empty());
        let me = o.c.set_profile(&name, avatar).await?;
        changed = true;
        println!("Everyone in the community now sees you as {}.", me.handle);
    }
    if let Some(h) = appear_offline {
        o.c.set_appear_offline(h).await?;
        println!(
            "{}",
            if h {
                "You now appear offline (on this computer). You still get messages."
            } else {
                "Others can see when you're online again."
            }
        );
    }
    let me = o.c.me().await?;
    if !changed {
        println!(
            "Your name here: {}",
            me.profile_name
                .clone()
                .unwrap_or_else(|| format!("{} (not set)", me.handle))
        );
        println!("Your key name:  {}", me.person.key_name);
        println!(
            "Your badge:     {} (colour {})",
            me.person.badge.emoji, me.person.badge.hue
        );
        if let Some(a) = &me.avatar {
            println!("Your avatar:    {a}");
        }
        println!(
            "Presence:       {}",
            if o.c.appears_offline().await? {
                "appearing offline"
            } else {
                "shown"
            }
        );
        println!(
            "\nChange it with `pooch profile --name \"Your Name\"`. Everyone in the community sees it; the key name and badge can't be changed."
        );
    }
    settle(o).await;
    Ok(ExitCode::SUCCESS)
}

/// `pooch nickname`: a private name for someone, on this computer only.
pub async fn nickname(
    client: &Client,
    which: Option<&str>,
    who: &str,
    nick: Option<&str>,
) -> Result<ExitCode, Failure> {
    let o = open(client, which).await?;
    let m = o.c.set_nickname(who, nick).await?;
    match &m.nickname {
        Some(n) => println!(
            "You'll see {} as \"{n}\". Only on this computer: nobody else sees it.",
            m.handle
        ),
        None => println!("Nickname removed: you'll see {} again.", m.handle),
    }
    o.c.close().await;
    Ok(ExitCode::SUCCESS)
}

/// `pooch channel topic`.
pub async fn channel_topic(
    client: &Client,
    which: Option<&str>,
    channel: &str,
    topic: Option<&str>,
) -> Result<ExitCode, Failure> {
    let o = open(client, which).await?;
    match topic {
        None => {
            let page = o.c.messages(channel, None, 1).await?;
            if page.channel.topic.is_empty() {
                println!("{} has no topic.", page.channel.label);
            } else {
                println!("{}: {}", page.channel.label, page.channel.topic);
            }
            o.c.close().await;
        }
        Some(t) => {
            let ch = o.c.set_topic(channel, t).await?;
            if ch.topic.is_empty() {
                println!("Cleared the topic of {}.", ch.label);
            } else {
                println!("{}: {}", ch.label, ch.topic);
            }
            settle(o).await;
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// `pooch channel restrict` / `open`.
pub async fn channel_restrict(
    client: &Client,
    which: Option<&str>,
    channel: &str,
    people: Option<&[String]>,
    yes: bool,
) -> Result<ExitCode, Failure> {
    let o = open(client, which).await?;
    match people {
        Some(p) => {
            if !crate::who::sure_about(&o, p, yes).await? {
                return crate::moderation::nothing(o).await;
            }
            let ch = o.c.restrict_channel(channel, p).await?;
            println!("{} is now {}.", ch.label, kind_words(&ch));
            println!(
                "Pooch makes new keys without everyone else before anyone posts there again, so they can't read anything new. What they could already read stays on their devices."
            );
        }
        None => {
            let ch = o.c.open_channel(channel).await?;
            println!("{} is open to everyone again.", ch.label);
            println!(
                "Everyone gets the channel's keys from now on; whether they can read what was said while it was restricted follows the community's history setting."
            );
        }
    }
    settle(o).await;
    Ok(ExitCode::SUCCESS)
}

/// `pooch agent pause/resume/mute/unmute`.
pub async fn agent_flag(
    client: &Client,
    which: Option<&str>,
    agent: &str,
    mute: bool,
    on: bool,
) -> Result<ExitCode, Failure> {
    let o = open(client, which).await?;
    let m = if mute {
        o.c.mute_agent(agent, on).await?
    } else {
        o.c.pause_agent(agent, on).await?
    };
    println!(
        "{}",
        match (mute, on) {
            (false, true) => format!(
                "Paused {}. It can still read, but can't post until you resume it (`pooch agent resume`).",
                m.handle
            ),
            (false, false) => format!("Resumed {}. It can post again.", m.handle),
            (true, true) => format!(
                "Muted {} for everyone. It can't post anywhere until an admin unmutes it.",
                m.handle
            ),
            (true, false) => format!("Unmuted {}.", m.handle),
        }
    );
    settle(o).await;
    Ok(ExitCode::SUCCESS)
}

/// `pooch agent allow-files/deny-files`.
pub async fn agent_files(
    client: &Client,
    which: Option<&str>,
    agent: &str,
    allowed: bool,
) -> Result<ExitCode, Failure> {
    let o = open(client, which).await?;
    let m = o.c.set_agent_files(agent, allowed).await?;
    let f = m.files.unwrap_or_default();
    println!(
        "{}",
        match (f.owner, f.admins) {
            (true, true) => format!("{} can open files where it can read messages.", m.handle),
            (true, false) => format!(
                "The person who runs {} lets it open files, but the community's admins don't yet, so it can't.",
                m.handle
            ),
            (false, true) => format!(
                "The community's admins let {} open files, but the person who runs it doesn't yet, so it can't.",
                m.handle
            ),
            (false, false) => format!(
                "{} can't open files. It sees only that a message has some.",
                m.handle
            ),
        }
    );
    settle(o).await;
    Ok(ExitCode::SUCCESS)
}

fn approval_line(a: &ApprovalInfo) -> String {
    let state = match &a.status {
        ApprovalStatus::Pending if a.you_can_answer => "waiting for you".to_string(),
        ApprovalStatus::Pending => format!(
            "waiting for {}",
            a.approvers
                .iter()
                .map(|p| p.name.as_str())
                .collect::<Vec<_>>()
                .join(" or ")
        ),
        ApprovalStatus::Approved { by } => format!("approved by {}", by.name),
        ApprovalStatus::Denied { by } => format!("denied by {}", by.name),
        ApprovalStatus::Expired => "expired".into(),
    };
    format!(
        "[{}] {} asks: {}  ({state}; id {})",
        clock(a.ts),
        a.agent.name,
        a.summary,
        &a.id[..12]
    )
}

/// `pooch approval list`.
pub async fn approvals(
    client: &Client,
    which: Option<&str>,
    channel: &str,
) -> Result<ExitCode, Failure> {
    let o = open(client, which).await?;
    let list = o.c.approvals(channel).await?;
    if list.is_empty() {
        println!("No approval requests here.");
    }
    for a in &list {
        println!("  {}", approval_line(a));
    }
    if list.iter().any(|a| a.you_can_answer) {
        println!(
            "\nAnswer with `pooch approval approve {channel} <id>` or `pooch approval deny {channel} <id>`."
        );
    }
    o.c.close().await;
    Ok(ExitCode::SUCCESS)
}

/// `pooch approval approve/deny`.
pub async fn answer(
    client: &Client,
    which: Option<&str>,
    channel: &str,
    id: &str,
    approve: bool,
) -> Result<ExitCode, Failure> {
    let o = open(client, which).await?;
    let q = o.c.answer_approval(channel, id, approve).await?;
    let wait = if o.online {
        CONFIRM_WAIT
    } else {
        Duration::ZERO
    };
    let status = o.c.wait_sent(q.item, wait).await?;
    report(
        &OutboxEntry { status, ..q },
        if approve { "Approved" } else { "Denied" },
    );
    o.c.close().await;
    Ok(ExitCode::SUCCESS)
}

/// `pooch outbox` (list, retry, discard).
pub async fn outbox(
    client: &Client,
    which: Option<&str>,
    retry: Option<u64>,
    discard: Option<u64>,
) -> Result<ExitCode, Failure> {
    let o = open(client, which).await?;
    if let Some(i) = retry {
        o.c.retry(i).await?;
        let st =
            o.c.wait_sent(
                i,
                if o.online {
                    CONFIRM_WAIT
                } else {
                    Duration::ZERO
                },
            )
            .await?;
        let q = OutboxEntry {
            item: i,
            channel: String::new(),
            kind: OutboxKind::Message,
            text: None,
            target: None,
            thread: None,
            reaction_on: None,
            queued_at: 0,
            status: st,
            files: Vec::new(),
            upload: None,
        };
        report(&q, "Sent");
    }
    if let Some(i) = discard {
        o.c.discard(i).await?;
        println!("Discarded item {i}.");
    }
    if o.online {
        // Give what's queued a moment to go out, so the list is current.
        let _ = o.c.wait_synced(Duration::from_secs(10)).await;
    }
    let labels: BTreeMap<String, String> =
        o.c.channels()
            .await?
            .into_iter()
            .map(|c| (c.id, c.label))
            .collect();
    let items = o.c.outbox().await?;
    if items.is_empty() {
        println!("Nothing waiting: everything you wrote has been sent.");
    }
    for e in &items {
        let where_ = labels
            .get(&e.channel)
            .cloned()
            .unwrap_or_else(|| format!("thread {}", e.channel.get(..8).unwrap_or_default()));
        let what = match e.kind {
            OutboxKind::Message => format!("\"{}\"", crate::files::with_files(e)),
            OutboxKind::Edit => format!("edit to \"{}\"", e.text.clone().unwrap_or_default()),
            OutboxKind::Delete => "delete".into(),
            OutboxKind::Reaction => format!("reaction {}", e.text.clone().unwrap_or_default()),
            OutboxKind::Task => "task change".into(),
            OutboxKind::Thread => format!("thread \"{}\"", e.text.clone().unwrap_or_default()),
            OutboxKind::Approval => format!("approval ({})", e.text.clone().unwrap_or_default()),
            OutboxKind::Other => "change".into(),
        };
        let st = match &e.status {
            OutboxStatus::Sending { waiting } => match &e.upload {
                Some(u) if !u.complete && u.total > 0 => {
                    format!("sending… ({waiting}, {} %)", crate::files::percent(u))
                }
                _ => format!("sending… ({waiting})"),
            },
            OutboxStatus::Sent { .. } => "sent, waiting for the community to confirm".into(),
            OutboxStatus::NotSent { reason } => format!("NOT SENT: {reason}"),
            OutboxStatus::Delivered { .. } => "delivered".into(),
            OutboxStatus::Discarded => "discarded".into(),
        };
        println!("  {:>3}  {where_:<20} {what}  — {st}", e.item);
    }
    if items
        .iter()
        .any(|e| matches!(e.status, OutboxStatus::NotSent { .. }))
    {
        println!("\nRetry with `pooch outbox --retry N`, or drop with `pooch outbox --discard N`.");
    }
    o.c.close().await;
    Ok(ExitCode::SUCCESS)
}

impl From<ClientError> for Failure {
    fn from(e: ClientError) -> Self {
        Failure::Client(e)
    }
}
