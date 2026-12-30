//! `pooch member …`, `pooch message delete` and `pooch moderation log`
//! (spike 10): keeping a community in order.
//!
//! What can't be taken back asks first, naming the person with the badge
//! from their key. In a script, where nobody can answer, it needs `--yes`.

use std::io::{IsTerminal, Write};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use pooch_client::{
    CleanUp, CleanUpState, Client, ClientError, Community, DeleteWindow, Event, LinksOff,
    MemberInfo, MessageRef, OutboxEntry, Person, Role,
};
use tokio::sync::broadcast::Receiver;
use tokio::sync::broadcast::error::RecvError;

use crate::Failure;
use crate::chat::{Open, clock, open, report, settle};

/// How long a clean-up may go without getting any further.
const STALLED: Duration = Duration::from_secs(30);
/// How long to wait for the server to turn off the invite links.
const LINKS_WAIT: Duration = Duration::from_secs(10);
/// How many recent messages `message delete` looks through.
const LOOK_BACK: usize = 500;

/// "🦊 Ben [member-3fa2c1]": the badge and the name nobody can choose, so
/// that someone who looks the same isn't taken for them.
pub(crate) fn named(p: &Person) -> String {
    if p.name.contains(&p.key_name) {
        format!("{} {}", p.badge.emoji, p.name)
    } else {
        format!("{} {} [{}]", p.badge.emoji, p.name, p.key_name)
    }
}

/// Asks before something that can't be taken back.
pub(crate) fn sure(yes: bool, question: &str) -> Result<bool, Failure> {
    if yes {
        return Ok(true);
    }
    if !std::io::stdin().is_terminal() {
        return Err(Failure::Client(ClientError {
            code: "confirm.needed".into(),
            message: "Pooch asks before it does this, and there's no terminal to ask on. Nothing was changed.".into(),
            action: "Add --yes if you're sure.".into(),
        }));
    }
    Ok(crate::ui::ask_yes(question, false))
}

pub(crate) async fn nothing(o: Open) -> Result<ExitCode, Failure> {
    println!("Nothing was changed.");
    o.c.close().await;
    Ok(ExitCode::SUCCESS)
}

fn refused(message: String) -> Failure {
    Failure::Client(ClientError {
        code: "auth.not_allowed".into(),
        message,
        action: String::new(),
    })
}

/// Says who it is about, and which agents stop with them.
async fn introduce(o: &Open, m: &MemberInfo) -> Result<(), Failure> {
    println!("{}", named(&m.person));
    if m.lookalike {
        println!(
            "  Another member's name looks the same. This is {}, with the badge {}.",
            m.person.long_id, m.person.badge.emoji
        );
    }
    for note in crate::who::notes(m) {
        println!("  {note}");
    }
    let agents: Vec<String> = o
        .c
        .members()
        .await?
        .into_iter()
        .filter(|a| {
            a.role != Role::Removed && a.agent_owner.as_ref().is_some_and(|w| w.id == m.person.id)
        })
        .map(|a| a.person.name)
        .collect();
    if !agents.is_empty() {
        println!("  Their agents stop too: {}.", agents.join(", "));
    }
    Ok(())
}

/// Waits for the server's answer about the invite links and says it.
async fn links(c: &Community, online: bool) -> Result<(), Failure> {
    let until = Instant::now() + if online { LINKS_WAIT } else { Duration::ZERO };
    loop {
        match c.links_off().await? {
            LinksOff::None => return Ok(()),
            LinksOff::Done { count: 0 } => {
                println!("There were no open invite links.");
                return Ok(());
            }
            LinksOff::Done { count } => {
                println!("Turned off {count} open invite link(s).");
                return Ok(());
            }
            LinksOff::Refused { reason } => {
                println!("The invite links are still on: {reason}");
                return Ok(());
            }
            LinksOff::Waiting if Instant::now() >= until => {
                println!(
                    "The invite links are still on: Pooch turns them off the next time you're connected."
                );
                return Ok(());
            }
            LinksOff::Waiting => tokio::time::sleep(Duration::from_millis(50)).await,
        }
    }
}

/// `pooch member remove`.
pub async fn remove(
    client: &Client,
    which: Option<&str>,
    who: &str,
    links_off: bool,
    yes: bool,
) -> Result<ExitCode, Failure> {
    let o = open(client, which).await?;
    let m = o.c.find_person(who).await?;
    if m.can.remove {
        introduce(&o, &m).await?;
        println!(
            "  They stop getting messages. What they've read stays on their devices, and what they wrote stays here. They can come back with a new invite link."
        );
        if !sure(yes, "Remove them?")? {
            return nothing(o).await;
        }
    }
    // Not offered: the refusal says why.
    let m = o.c.remove_member(&m.person.id, links_off).await?;
    println!("Removed {}.", m.handle);
    if links_off {
        links(&o.c, o.online).await?;
    } else {
        println!(
            "Invite links made before now don't let them back in, but someone else can still use them. Turn them off with `pooch member links-off`."
        );
    }
    settle(o).await;
    Ok(ExitCode::SUCCESS)
}

fn window_words(w: DeleteWindow) -> &'static str {
    match w {
        DeleteWindow::Hour => "Their messages from the last hour are deleted for everyone.",
        DeleteWindow::Day => "Their messages from the last 24 hours are deleted for everyone.",
        DeleteWindow::Week => "Their messages from the last 7 days are deleted for everyone.",
        DeleteWindow::All => "All of their messages in channels are deleted for everyone.",
    }
}

/// `pooch member ban`.
pub async fn ban(
    client: &Client,
    which: Option<&str>,
    who: &str,
    delete: Option<DeleteWindow>,
    links_off: bool,
    yes: bool,
) -> Result<ExitCode, Failure> {
    let o = open(client, which).await?;
    let mut events = o.c.subscribe();
    let m = o.c.find_person(who).await?;
    if m.can.ban {
        introduce(&o, &m).await?;
        println!(
            "  {}",
            if m.role == Role::Removed {
                "They aren't in the community now. No invite lets them back in until someone lifts the ban."
            } else {
                "They stop getting messages, and no invite lets them back in until someone lifts the ban. What they've read stays on their devices."
            }
        );
        if let Some(w) = delete {
            println!("  {} This can't be undone.", window_words(w));
        }
        println!(
            "  Someone determined can still come back as somebody new, if anyone gives them a new invite link."
        );
        if !sure(yes, "Ban them?")? {
            return nothing(o).await;
        }
    }
    let m = o.c.ban_member(&m.person.id, delete, links_off).await?;
    println!("Banned {}.", m.handle);
    if links_off {
        links(&o.c, o.online).await?;
    }
    if delete.is_some() {
        watch_clean_up(&o, &mut events, &m.person.id).await?;
    }
    settle(o).await;
    Ok(ExitCode::SUCCESS)
}

/// Follows a clean-up until it's done, or nothing moves any more.
async fn watch_clean_up(o: &Open, events: &mut Receiver<Event>, who: &str) -> Result<(), Failure> {
    let live = std::io::stdout().is_terminal();
    let later = "Pooch goes on deleting their messages the next time you run a pooch command while connected.";
    if !o.online {
        println!("{later}");
        return Ok(());
    }
    let mut shown = false;
    let mut moved = Instant::now();
    let last: Option<CleanUp> = loop {
        match tokio::time::timeout(Duration::from_secs(1), events.recv()).await {
            Ok(Ok(Event::CleanUp { clean_up })) if clean_up.who.id == who => {
                if clean_up.state != CleanUpState::Working {
                    break Some(clean_up);
                }
                moved = Instant::now();
                if live {
                    print!(
                        "\rDeleting their messages… {} done, {} to go   ",
                        clean_up.done, clean_up.left
                    );
                    let _ = std::io::stdout().flush();
                    shown = true;
                }
            }
            Ok(Err(RecvError::Closed)) => break None,
            // Other things happen meanwhile.
            _ if moved.elapsed() > STALLED => break None,
            _ => {}
        }
    };
    if shown {
        println!();
    }
    match last {
        Some(c) if c.state == CleanUpState::Finished => match c.done {
            0 => println!("There were no messages to delete."),
            n => println!("Deleted {n} message(s)."),
        },
        Some(c) => println!("Stopped after deleting {} message(s).", c.done),
        None => println!("{later}"),
    }
    Ok(())
}

/// `pooch member unban`.
pub async fn unban(client: &Client, which: Option<&str>, who: &str) -> Result<ExitCode, Failure> {
    let o = open(client, which).await?;
    let m = o.c.unban_member(who).await?;
    println!(
        "Lifted the ban on {}. They aren't back by that: send them a new invite link (`pooch invite`). Links made before the ban don't work for them.",
        m.handle
    );
    settle(o).await;
    Ok(ExitCode::SUCCESS)
}

fn role_words(r: Role) -> &'static str {
    match r {
        Role::Owner => "the owner",
        Role::Admin => "an admin",
        Role::Mod => "a moderator",
        Role::Member => "an ordinary member",
        Role::Removed => "not a member",
    }
}

/// `pooch member role`.
pub async fn role(
    client: &Client,
    which: Option<&str>,
    who: &str,
    role: Role,
    yes: bool,
) -> Result<ExitCode, Failure> {
    let o = open(client, which).await?;
    // Giving somebody less needs no second look.
    if role != Role::Member && !crate::who::sure_about(&o, &[who.to_string()], yes).await? {
        return nothing(o).await;
    }
    let m = o.c.set_role(who, role).await?;
    println!("{} is now {}.", m.handle, role_words(m.role));
    match role {
        Role::Admin => println!(
            "Admins can manage channels and roles, and remove or ban anyone but the owner."
        ),
        Role::Mod => println!(
            "Moderators can delete anyone's messages in channels, and remove or ban members and other moderators."
        ),
        _ => {}
    }
    settle(o).await;
    Ok(ExitCode::SUCCESS)
}

/// `pooch member banned`.
pub async fn banned(client: &Client, which: Option<&str>) -> Result<ExitCode, Failure> {
    let o = open(client, which).await?;
    let list = o.c.banned().await?;
    if list.is_empty() {
        println!("Nobody is banned.");
    }
    for b in &list {
        let by = match (&b.by, b.ts) {
            (Some(p), Some(ts)) => format!("  banned by {} on {}", p.name, day(ts)),
            _ => String::new(),
        };
        println!("  {}{by}", named(&b.member.person));
    }
    if !list.is_empty() {
        println!("\nLift a ban with `pooch member unban <name>`.");
    }
    o.c.close().await;
    Ok(ExitCode::SUCCESS)
}

/// `pooch member links-off`.
pub async fn links_off(client: &Client, which: Option<&str>) -> Result<ExitCode, Failure> {
    let o = open(client, which).await?;
    o.c.turn_off_links().await?;
    links(&o.c, o.online).await?;
    o.c.close().await;
    Ok(ExitCode::SUCCESS)
}

/// `pooch member review`: what waits for the owner, and the owner's answer.
pub async fn review(
    client: &Client,
    which: Option<&str>,
    who: Option<&str>,
    uphold: Option<bool>,
) -> Result<ExitCode, Failure> {
    let o = open(client, which).await?;
    if let (Some(who), Some(uphold)) = (who, uphold) {
        let m = o.c.decide_review(who, uphold).await?;
        println!(
            "{}",
            match (uphold, m.banned) {
                (false, _) => format!("{} stays, as an ordinary member.", m.handle),
                (true, true) => format!("{} is banned.", m.handle),
                (true, false) => format!("{} is removed.", m.handle),
            }
        );
        settle(o).await;
        return Ok(ExitCode::SUCCESS);
    }
    let list = o.c.reviews().await?;
    if list.is_empty() {
        println!("Nothing is waiting for the owner.");
    }
    for r in &list {
        println!("{}", r.text);
        for p in &r.people {
            println!(
                "  {}: {}",
                named(&p.person),
                if p.ban { "a ban" } else { "a removal" }
            );
        }
    }
    if list.iter().any(|r| r.you_decide) {
        println!(
            "\nDecide about each with `pooch member review <name> uphold` or `pooch member review <name> dismiss`."
        );
    }
    o.c.close().await;
    Ok(ExitCode::SUCCESS)
}

/// `pooch message delete`.
pub async fn delete_message(
    client: &Client,
    which: Option<&str>,
    address: &str,
    id: &str,
    yes: bool,
) -> Result<ExitCode, Failure> {
    let o = open(client, which).await?;
    let page = o.c.messages(address, None, LOOK_BACK).await?;
    let id = id.trim().to_ascii_lowercase();
    let found: Vec<_> = page
        .messages
        .iter()
        .filter(|m| id.len() >= 8 && m.id.starts_with(&id))
        .collect();
    let [m] = found.as_slice() else {
        return Err(Failure::Client(ClientError {
            code: "not_found".into(),
            message: format!(
                "There's no message with that ID among the last {LOOK_BACK} in {}.",
                page.channel.label
            ),
            action: format!("`pooch read {address} --ids` shows the ID of each message."),
        }));
    };
    if m.deleted {
        println!("That message is deleted already.");
        o.c.close().await;
        return Ok(ExitCode::SUCCESS);
    }
    if !m.mine && !page.channel.can_moderate {
        return Err(refused(
            if page.channel.kind == pooch_client::ChannelKind::Dm {
                "In a DM, only the person who wrote a message can delete it.".into()
            } else {
                "Only moderators, admins and the owner can delete other people's messages.".into()
            },
        ));
    }
    let what = if m.text.is_empty() {
        format!("{} file(s)", m.files.len())
    } else {
        format!("\"{}\"", m.text)
    };
    println!("{}: {what}", named(&m.author));
    if m.mine {
        println!("  It's deleted for everyone, files included.");
    } else {
        println!(
            "  It's deleted for everyone, files included. People see that a moderator removed it, and the moderation log says it was you."
        );
    }
    if !sure(yes, "Delete it?")? {
        return nothing(o).await;
    }
    let q =
        o.c.delete(&page.channel.id, MessageRef::Id(m.id.clone()))
            .await?;
    let wait = Duration::from_secs(if o.online { 20 } else { 0 });
    let status = o.c.wait_sent(q.item, wait).await?;
    report(&OutboxEntry { status, ..q }, "Deleted");
    o.c.close().await;
    Ok(ExitCode::SUCCESS)
}

/// The day of a time in ms since 1970 (UTC), as 2026-12-23.
pub(crate) fn day(ts_ms: u64) -> String {
    // Civil date from days since 1970 (Howard Hinnant's algorithm).
    let z = i64::try_from(ts_ms / 86_400_000).unwrap_or(0) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

/// `pooch moderation log`.
pub async fn log(client: &Client, which: Option<&str>, limit: usize) -> Result<ExitCode, Failure> {
    let o = open(client, which).await?;
    let list = o.c.moderation_log().await?;
    if list.is_empty() {
        println!("Nothing yet.");
    }
    // Oldest first, like every other list of what happened.
    for l in list.iter().take(limit).rev() {
        println!(
            "{} {}  {} {} {}{}{}",
            day(l.ts),
            clock(l.ts),
            l.by.name,
            l.action,
            l.target.name,
            if l.detail.is_empty() { "" } else { " " },
            l.detail
        );
    }
    if list.len() > limit {
        println!("({} earlier: use --limit)", list.len() - limit);
    }
    println!(
        "\nTimes are as each person's own clock had them. This list is for moderators, but every member's device holds what it's made from."
    );
    o.c.close().await;
    Ok(ExitCode::SUCCESS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn days_are_right() {
        assert_eq!(day(0), "1970-01-01");
        assert_eq!(day(951_782_400_000), "2000-02-29");
        assert_eq!(day(1_798_070_399_999), "2026-12-23");
        assert_eq!(day(1_798_070_400_000), "2026-12-24");
    }

    #[test]
    fn people_are_named_with_what_nobody_can_choose() {
        let mut p = Person {
            name: "Ben".into(),
            key_name: "member-3fa2c1".into(),
            ..Person::default()
        };
        p.badge.emoji = "🦊".into();
        assert_eq!(named(&p), "🦊 Ben [member-3fa2c1]");
        p.name = "Ben (member-3fa2c1)".into();
        assert_eq!(named(&p), "🦊 Ben (member-3fa2c1)");
    }
}
