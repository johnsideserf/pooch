//! `pooch search` and `pooch files` (spike 11). Both work with what is on
//! this computer and connect to nobody.

use std::io::IsTerminal;
use std::process::ExitCode;

use pooch_client::{
    Client, ClientError, KeptFiles, Piece, SearchFilter, SearchFilterKind, SearchHit, SearchQuery,
};

use crate::Failure;

/// `2026-12-26 14:05 UTC`.
fn when(ts_ms: u64) -> String {
    let (y, m, d) = date(ts_ms / 86_400_000);
    format!("{y}-{m:02}-{d:02} {}", crate::chat::clock(ts_ms))
}

/// The date `days` after 1 January 1970.
fn date(mut days: u64) -> (u64, u64, u64) {
    let leap = |y: u64| y.is_multiple_of(4) && !y.is_multiple_of(100) || y.is_multiple_of(400);
    let mut y = 1970;
    while days >= 365 + u64::from(leap(y)) {
        days -= 365 + u64::from(leap(y));
        y += 1;
    }
    let feb = 28 + u64::from(leap(y));
    let mut m = 1;
    for len in [31, feb, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31] {
        if days < len {
            break;
        }
        days -= len;
        m += 1;
    }
    (y, m, days + 1)
}

/// The text, with what was searched for in bold on a terminal.
fn marked(pieces: &[Piece], bold: bool) -> String {
    pieces
        .iter()
        .map(|p| match p.hit && bold {
            true => format!("\u{1b}[1m{}\u{1b}[0m", p.text),
            false => p.text.clone(),
        })
        .collect::<String>()
        .replace('\n', " ")
}

fn print_hit(h: &SearchHit, notes: &[String], bold: bool) {
    println!(
        "{}  {} {}  {}",
        h.channel.label,
        h.author.badge.emoji,
        h.author.name,
        when(h.ts)
    );
    for n in notes {
        println!("    ({n})");
    }
    if h.flagged {
        println!("    (written while its author was being removed; `pooch read` shows it)");
    }
    let text = marked(&h.text, bold);
    if !text.is_empty() {
        let edited = if h.edited { " (edited)" } else { "" };
        println!("    {text}{edited}");
    }
    for f in &h.files {
        println!("    📎 {}", marked(f, bold));
    }
}

/// Why a filter doesn't say who or where.
fn unclear(f: &SearchFilter) -> ClientError {
    let (people, option) = match f.kind {
        SearchFilterKind::From => (true, "--from"),
        _ => (false, "--in"),
    };
    let names: Vec<String> = if people {
        f.people.iter().map(crate::moderation::named).collect()
    } else {
        let one = |c: &pooch_client::SearchChannel| format!("{} ({})", c.label, &c.id[..8]);
        f.channels.iter().map(one).collect()
    };
    let (message, action) = match (names.is_empty(), people) {
        (true, true) => (
            format!("Nobody here is called \"{}\".", f.value),
            "See `pooch members` for everyone's names.".into(),
        ),
        (true, false) => (
            format!("There's no channel \"{}\" that you can read.", f.value),
            "See `pooch channel list` for yours.".into(),
        ),
        (false, _) => (
            format!("\"{}\" could be: {}.", f.value, names.join(", ")),
            format!("Say which one with the code in brackets, like `{option} CODE`."),
        ),
    };
    ClientError {
        code: "search.unclear".into(),
        message,
        action,
    }
}

/// What `pooch search` was asked.
pub struct Ask {
    /// The words, as typed.
    pub words: Vec<String>,
    /// `--in`.
    pub channel: Option<String>,
    /// `--from`.
    pub from: Option<String>,
    /// `--files`.
    pub files: bool,
    /// `--limit`.
    pub limit: usize,
}

/// `pooch search`.
pub async fn search(client: &Client, which: Option<&str>, ask: Ask) -> Result<ExitCode, Failure> {
    let mut q = SearchQuery {
        text: ask.words.join(" "),
        from: ask.from.into_iter().collect(),
        channels: ask.channel.into_iter().collect(),
        files: ask.files,
        before: None,
        limit: ask.limit,
    };
    let c = client.open_offline(which).await?;
    let who = crate::who::everyone(&c).await?;
    let bold = std::io::stdout().is_terminal();
    let mut shown = 0;
    let last = loop {
        let mut page = c.search(&q).await?;
        if let Some(f) = page.filters.iter().find(|f| !f.clear) {
            let e = unclear(f);
            c.close().await;
            return Err(e.into());
        }
        for h in &page.hits {
            let notes = who.get(&h.author.id).map(crate::who::notes);
            print_hit(h, &notes.unwrap_or_default(), bold);
        }
        shown += page.hits.len();
        let left = ask.limit.saturating_sub(shown);
        match page.next.take() {
            Some(next) if left > 0 => {
                q.before = Some(next);
                q.limit = left;
            }
            _ => break page,
        }
    };
    if !last.searched {
        println!("Say what to look for, like `pooch search game night`.");
    } else if last.found == 0 {
        println!("Nothing found.");
    } else if last.found > shown {
        println!(
            "\nThe newest {shown} of {}. See more with `--limit {}`.",
            last.found,
            (shown * 4).min(last.found)
        );
    }
    if last.missing {
        println!("(Some messages haven't reached this computer yet, so they weren't searched.)");
    }
    match last.unreadable {
        0 => {}
        1 => println!("(1 message here can't be read on this computer, so it wasn't searched.)"),
        n => println!(
            "({n} messages here can't be read on this computer, so they weren't searched.)"
        ),
    }
    c.close().await;
    Ok(ExitCode::SUCCESS)
}

fn print_kept(k: &KeptFiles) {
    println!(
        "Downloaded files take {} on this computer, of at most {}.",
        pooch_files::size_words(k.used),
        pooch_files::size_words(k.limit)
    );
}

/// `pooch files`.
pub async fn files(
    client: &Client,
    which: Option<&str>,
    limit_gb: Option<f64>,
    clear: bool,
) -> Result<ExitCode, Failure> {
    let c = client.open_offline(which).await?;
    if let Some(gb) = limit_gb {
        // Out of range numbers end up at the ends, and are refused there.
        c.set_kept_limit((gb * f64::from(1 << 30)) as u64).await?;
    }
    if clear {
        c.clear_files().await?;
        println!("Cleared. You can download files again while the community still has them.");
    }
    print_kept(&c.kept_files().await?);
    if limit_gb.is_none() && !clear {
        println!(
            "Over that, the ones you haven't opened for longest are removed first. Change it with `pooch files --limit 5` (GB), or remove them all with `pooch files --clear`."
        );
    }
    c.close().await;
    Ok(ExitCode::SUCCESS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_and_times() {
        assert_eq!(when(0), "1970-01-01 00:00 UTC");
        assert_eq!(when(951_782_400_000), "2000-02-29 00:00 UTC");
        assert_eq!(when(1_798_329_599_000), "2026-12-26 23:59 UTC");
        assert_eq!(when(1_735_689_600_000), "2025-01-01 00:00 UTC");
    }

    #[test]
    fn matches_are_bold_on_a_terminal_only() {
        let piece = |text: &str, hit| Piece {
            text: text.into(),
            hit,
        };
        let p = [piece("a ", false), piece("cat", true), piece("\nb", false)];
        assert_eq!(marked(&p, false), "a cat b");
        assert_eq!(marked(&p, true), "a \u{1b}[1mcat\u{1b}[0m b");
    }
}
