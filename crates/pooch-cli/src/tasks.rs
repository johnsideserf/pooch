//! `pooch thread …` and `pooch task …` (spike 12). All of it goes through
//! the outbox, so it works with nobody there. A title two threads have is
//! never guessed: Pooch lists them with short IDs to use instead.

use std::process::ExitCode;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use pooch_client::{Client, MessageRef, OutboxEntry, StartedThread, TaskUpdate, ThreadInfo};
use pooch_core::due::Day;

use crate::Failure;
use crate::chat::{CONFIRM_WAIT, Open, clock, open, report, target};

/// The board's columns, in order.
const COLUMNS: [(&str, &str); 4] = [
    ("open", "Open"),
    ("in progress", "In progress"),
    ("blocked", "Blocked"),
    ("done", "Done"),
];
/// Done tasks the board shows; the rest are counted.
const DONE_SHOWN: usize = 5;

async fn sent(o: &Open, q: OutboxEntry, what: &str) -> Result<(), Failure> {
    let wait = if o.online {
        CONFIRM_WAIT
    } else {
        Duration::ZERO
    };
    let status = o.c.wait_sent(q.item, wait).await?;
    report(&OutboxEntry { status, ..q }, what);
    Ok(())
}

fn short(t: &ThreadInfo) -> &str {
    t.id.get(..8).unwrap_or(&t.id)
}

fn replies(n: usize) -> String {
    match n {
        0 => "no replies".into(),
        1 => "1 reply".into(),
        n => format!("{n} replies"),
    }
}

/// `due 2027-01-05`, and whether that is over.
fn due(t: &ThreadInfo) -> String {
    let Some(task) = &t.task else {
        return String::new();
    };
    let Some(day) = &task.due else {
        return String::new();
    };
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0);
    let late = task.status != "done" && Day::parse(day).is_some_and(|d| d.over_everywhere(now));
    format!(", due {day}{}", if late { " (OVERDUE)" } else { "" })
}

/// `pooch thread open`.
pub async fn thread_open(
    client: &Client,
    which: Option<&str>,
    channel: &str,
    message: &str,
    title: Option<&str>,
) -> Result<ExitCode, Failure> {
    let o = open(client, which).await?;
    let log = target(&o, channel).await?;
    let title = match title {
        Some(t) => t.to_string(),
        None => o.c.suggest_title(&log, message).await?,
    };
    let root = MessageRef::Id(message.into());
    let StartedThread { thread, entry } = o.c.start_thread(&log, root, &title).await?;
    println!("Started the thread \"{}\".", thread.title);
    println!("Write in it with: pooch say \"{}\" \"…\"", thread.title);
    sent(&o, entry, "Sent").await?;
    o.c.close().await;
    Ok(ExitCode::SUCCESS)
}

/// `pooch thread list`.
pub async fn thread_list(
    client: &Client,
    which: Option<&str>,
    channel: &str,
) -> Result<ExitCode, Failure> {
    let o = open(client, which).await?;
    let log = target(&o, channel).await?;
    let all = o.c.threads(&log).await?;
    if all.is_empty() {
        println!("No threads here yet. Start one with: pooch thread open {channel} MESSAGE-ID");
        println!("(`pooch read {channel} --ids` shows the IDs.)");
    }
    for t in &all {
        let last = match (&t.last_by, t.last_ts) {
            (Some(who), Some(ts)) => format!(", last by {} at {}", who.name, clock(ts)),
            _ => String::new(),
        };
        let task = t.task.as_ref().map(|k| format!("  [{}]", k.status));
        println!(
            "  {}  {}{}  ({}{last}{}){}",
            short(t),
            t.title,
            task.unwrap_or_default(),
            replies(t.replies),
            due(t),
            if t.waiting { "  not sent yet" } else { "" }
        );
    }
    o.c.close().await;
    Ok(ExitCode::SUCCESS)
}

/// `pooch task open`.
pub async fn task_open(
    client: &Client,
    which: Option<&str>,
    channel: &str,
    title: &str,
) -> Result<ExitCode, Failure> {
    let o = open(client, which).await?;
    let log = target(&o, channel).await?;
    let StartedThread { thread, entry } = o.c.open_task(&log, title).await?;
    println!("Opened task \"{}\" in {channel}.", thread.title);
    sent(&o, entry, "Sent").await?;
    o.c.close().await;
    Ok(ExitCode::SUCCESS)
}

/// `pooch task assign/start/block/done/due`.
pub async fn task_set(
    client: &Client,
    which: Option<&str>,
    task: &str,
    mut change: TaskUpdate,
) -> Result<ExitCode, Failure> {
    let o = open(client, which).await?;
    let me = o.c.me().await?;
    if change.assignee.as_deref() == Some("me") {
        change.assignee = Some(me.person.id.clone());
    }
    let assigned = change.assignee.is_some();
    let q = o.c.update_task(task, change).await?;
    let channel = q.channel.clone();
    sent(&o, q, "Done").await?;
    if assigned {
        // Assigning isn't commanding (design §10): say so.
        let page = o.c.messages(&channel, None, 1).await?;
        let to = page.thread.and_then(|t| t.task).and_then(|t| t.assignee);
        crate::who::warn(&o, &to).await?;
        let all = o.c.members().await?;
        let agent = to.and_then(|p| all.into_iter().find(|m| m.person.id == p.id));
        if let Some(a) = agent.filter(|a| a.is_agent)
            && let Some(owner) = a.agent_owner.filter(|w| w.id != me.person.id)
        {
            println!(
                "{} is {}'s agent: {} decides whether it acts on this.",
                a.person.name, owner.name, owner.name
            );
        }
    }
    o.c.close().await;
    Ok(ExitCode::SUCCESS)
}

/// `pooch task board`.
pub async fn board(
    client: &Client,
    which: Option<&str>,
    channel: &str,
    mine: bool,
) -> Result<ExitCode, Failure> {
    let o = open(client, which).await?;
    let log = target(&o, channel).await?;
    let me = o.c.me().await?.person.id;
    let mut tasks = o.c.threads(&log).await?;
    tasks.retain(|t| {
        let to = t.task.as_ref().map(|k| k.assignee.as_ref().map(|p| &p.id));
        to.is_some_and(|to| !mine || to == Some(&me))
    });
    for (status, name) in COLUMNS {
        let of = |t: &&ThreadInfo| t.task.as_ref().is_some_and(|k| k.status == status);
        let column: Vec<&ThreadInfo> = tasks.iter().filter(of).collect();
        println!("{name} ({})", column.len());
        let shown = if status == "done" {
            DONE_SHOWN
        } else {
            usize::MAX
        };
        for t in column.iter().take(shown) {
            let who = t.task.as_ref().and_then(|k| k.assignee.as_ref());
            println!(
                "  {}  {}  ({}{}, {})",
                short(t),
                t.title,
                who.map_or("nobody", |p| p.name.as_str()),
                due(t),
                replies(t.replies)
            );
        }
        if column.len() > shown {
            println!("  … and {} older", column.len() - shown);
        }
    }
    o.c.close().await;
    Ok(ExitCode::SUCCESS)
}
