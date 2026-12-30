//! `pooch device list` and `pooch device remove` (spike 15), and the line
//! that says your devices changed since you last looked (spike 16).

use std::process::ExitCode;
use std::time::{Duration, Instant};

use pooch_client::{
    Client, Community, ConnectionStatus, DeviceChange, DeviceInfo, DeviceNews, DeviceNewsItem,
    DeviceRef, EndedHow,
};
use pooch_core::member::MemberCore;

use crate::Failure;
use crate::chat::{Open, open, open_quietly, settle};
use crate::moderation::{day, nothing, sure};

/// How long to wait for the server to let go of the device you're on.
const GOODBYE: Duration = Duration::from_secs(10);

/// "device-3fa2c1 "Pixel"".
fn named(d: &DeviceInfo) -> String {
    match &d.name {
        Some(n) => format!("{} \"{n}\"", d.id),
        None => d.id.clone(),
    }
}

/// Where it came from, and whether it's the one you're on.
fn about(d: &DeviceInfo) -> String {
    let mut s = match (d.added_ts, &d.added_by) {
        (None, _) if d.recovered_ts.is_some() => format!(
            "from your recovery code, {}",
            day(d.recovered_ts.unwrap_or_default())
        ),
        (None, _) => "your first device".to_string(),
        (Some(ts), Some(by)) => format!("added {} by {by}", day(ts)),
        (Some(ts), None) => format!("added {} by a device you no longer have", day(ts)),
    };
    if let Some(ts) = d.learned_ts {
        s.push_str(&format!(
            " (that device's clock; this one learned of it {})",
            day(ts)
        ));
    }
    if d.this_one {
        s.push_str(" (you're using this one)");
    }
    if d.new {
        s.push_str("  ← new");
    }
    if d.leaving {
        s.push_str("  ← being removed: the community hasn't confirmed it yet");
    }
    s
}

/// What changed since you last looked, in one line; `None` for nothing.
fn changed(community: &str, news: &DeviceNews) -> Option<String> {
    let counts = [
        (news.added, "added"),
        (news.removed, "removed"),
        (news.added_and_removed, "added and gone again"),
    ];
    let parts: Vec<String> = counts
        .iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, what)| format!("{n} {what}"))
        .collect();
    (!parts.is_empty()).then(|| {
        format!(
            "Your devices in {community} changed since you last looked: {}. See `pooch device list`.",
            parts.join(", ")
        )
    })
}

/// Says on stderr that your devices changed since you last looked. A
/// script that reads what a command prints doesn't see it, and nothing
/// here can make a command fail.
pub async fn tell(c: &Community) {
    if let Ok(news) = c.device_news().await
        && let Some(line) = changed(&c.info().name, &news)
    {
        eprintln!("{line}");
    }
}

/// [`tell`], for the commands that work with the core directly.
pub fn tell_core(core: &MemberCore) {
    let news = pooch_client::device_news_of(core);
    if let Some(line) = changed(&core.profile().config.community_name, &news) {
        eprintln!("{line}");
    }
}

fn by(d: Option<&DeviceRef>) -> String {
    d.map_or(String::new(), |d| format!(" by {}", ref_named(d)))
}

fn ref_named(d: &DeviceRef) -> String {
    match &d.name {
        Some(n) => format!("{} \"{n}\"", d.id),
        None => d.id.clone(),
    }
}

/// What happened to a device that isn't yours any more.
fn no_longer(n: &DeviceNewsItem) -> Option<String> {
    let who = ref_named(&n.device);
    let at = day(n.ts);
    match n.what {
        DeviceChange::Added => None,
        DeviceChange::Removed => Some(match &n.removed_by {
            Some(d) if d.id == n.device.id => format!("{who}  removed {at} by itself"),
            Some(d) => format!("{who}  removed {at}{}", by(Some(d))),
            None if n.by_code => format!(
                "{who}  out since {at}, when your recovery code was used. If that wasn't you, somebody else has your code: use your newest one now, if you still can, and tell people another way"
            ),
            None => format!("{who}  out since {at}, with the device that added it"),
        }),
        DeviceChange::AddedAndRemoved => Some(format!(
            "{who}  added{} and out again {at}{}",
            by(n.added_by.as_ref()),
            by(n.removed_by.as_ref())
        )),
    }
}

/// Each community has its own list, which is easy to miss.
fn elsewhere(client: &Client, here: &str) -> Result<Vec<String>, Failure> {
    let all = client.communities()?;
    let others = all.into_iter().filter(|c| c.member_here && c.id != here);
    Ok(others.map(|c| c.name).collect())
}

/// `pooch device list`. Looking at it counts as having been told.
pub async fn list(client: &Client, which: Option<&str>) -> Result<ExitCode, Failure> {
    let o = open_quietly(client, which).await?;
    let news = o.c.device_news().await?;
    let all = o.c.my_devices().await?;
    println!("Your devices in {}:", o.c.info().name);
    let names: Vec<String> = all.iter().map(named).collect();
    let width = names.iter().map(|n| n.chars().count()).max().unwrap_or(0);
    for (d, name) in all.iter().zip(&names) {
        println!("  {name:<width$}  {}", about(d));
    }
    let out: Vec<String> = news.items.iter().filter_map(no_longer).collect();
    let out_total = news.removed + news.added_and_removed;
    if out_total > 0 {
        println!("\nNo longer yours since you last looked: {out_total}");
        for line in &out {
            println!("  {line}");
        }
        let more = out_total.saturating_sub(out.len());
        if more > 0 && !out.is_empty() {
            println!("  and {more} more");
        }
    }
    if news.items.iter().any(|n| n.again) {
        println!(
            "\nPooch's note of what it had told you is missing, so some of what is marked as new may be old."
        );
    }
    println!(
        "\nIf you don't know one of them, remove it with `pooch device remove <device>`. Names are only on this computer."
    );
    let others = elsewhere(client, &o.c.info().id)?;
    if !others.is_empty() {
        println!(
            "Each community has its own list: see also --community for {}.",
            others.join(", ")
        );
    }
    // Only what was just shown: something may have come in meanwhile. If it
    // can't be noted, the next command says it again, which is better than
    // failing here.
    let _ = o.c.answer_device_news(news.until).await;
    o.c.close().await;
    Ok(ExitCode::SUCCESS)
}

/// What the person should know before they say yes.
fn explain(client: &Client, o: &Open, d: &DeviceInfo, all: &[DeviceInfo]) -> Result<(), Failure> {
    println!("{}: {}", named(d), about(d));
    println!(
        "  It gets nothing new from {} and can't post as you any more. This can't be undone; to use it again, link it as a new device.",
        o.c.info().name
    );
    println!("  It keeps what it already has: messages, and files it downloaded.");
    if all.len() == 1 {
        println!(
            "  It is your last one: after this only your recovery code can bring you back into {}. Without a saved code (`pooch recovery status`) nobody can, not even you.",
            o.c.info().name
        );
    } else {
        println!(
            "  Somebody who holds it can still try to remove your other devices. If that happens, your recovery code brings your account back (`pooch recovery use`); without a code, nothing does. If it was stolen, look at `pooch device list` now and then."
        );
    }
    let added: Vec<String> = all
        .iter()
        .filter(|o| o.added_by.as_ref() == Some(&d.id))
        .map(named)
        .collect();
    if !added.is_empty() {
        println!(
            "  Devices it added stay yours: {}. Remove those too if you don't know them.",
            added.join(", ")
        );
    }
    let others = elsewhere(client, &o.c.info().id)?;
    if !others.is_empty() {
        println!(
            "  This is only about {}. If you use that device in {} as well, remove it there too (--community).",
            o.c.info().name,
            others.join(", ")
        );
    }
    Ok(())
}

/// Waits until the server has let go of the device this runs on.
async fn gone(c: &Community) -> Result<bool, Failure> {
    let until = Instant::now() + GOODBYE;
    loop {
        let now = c.connection().await?;
        if let ConnectionStatus::Ended { how, .. } = now {
            return Ok(matches!(how, EndedHow::DeviceRemoved | EndedHow::Recovered));
        }
        if Instant::now() >= until {
            return Ok(false);
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// `pooch device remove`.
pub async fn remove(
    client: &Client,
    which: Option<&str>,
    device: &str,
    this_device: bool,
    last_device: bool,
    yes: bool,
) -> Result<ExitCode, Failure> {
    let o = open(client, which).await?;
    let d = o.c.find_device(device).await?;
    let all = o.c.my_devices().await?;
    let meant = if all.len() == 1 {
        last_device
    } else {
        this_device || !d.this_one
    };
    if meant {
        explain(client, &o, &d, &all)?;
        if !sure(yes, "Remove this device?")? {
            return nothing(o).await;
        }
    }
    // Not meant: the refusal says what to do.
    o.c.remove_device(&d.key, this_device, last_device).await?;
    println!("Removed {}.", named(&d));
    if !d.this_one {
        settle(o).await;
        return Ok(ExitCode::SUCCESS);
    }
    if o.online && gone(&o.c).await? {
        println!("This device was removed from your account. What's saved on it stays readable.");
    } else {
        println!(
            "(Saved on this computer; it reaches the community the next time you're connected.)"
        );
    }
    o.c.close().await;
    Ok(ExitCode::SUCCESS)
}
