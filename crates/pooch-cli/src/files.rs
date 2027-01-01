//! `pooch send-file` and `pooch save-file` (spike 9), and how files show
//! in message lists.

use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use pooch_client::{
    Client, ClientError, FileInfo, FileProgress, MessageItem, MessageRef, NewFile, NewMessage,
    OutboxEntry, OutboxStatus,
};

use crate::Failure;
use crate::chat::{open, report, target};

/// How long `send-file` waits without the upload getting any further.
const STALLED: Duration = Duration::from_secs(30);
/// How many recent messages `save-file` looks through.
const LOOK_BACK: usize = 500;

fn error(code: &str, message: impl Into<String>, action: impl Into<String>) -> Failure {
    Failure::Client(ClientError {
        code: code.into(),
        message: message.into(),
        action: action.into(),
    })
}

/// What to type to save a file: the start of its message's ID, and its
/// number in the message.
fn code(message: &str, f: &FileInfo) -> String {
    format!("{}-{}", message.get(..8).unwrap_or(message), f.index + 1)
}

/// A file, as a message list shows it.
pub fn line(message: &str, f: &FileInfo) -> String {
    let alt = match &f.alt {
        Some(a) => format!(" \"{a}\""),
        None => String::new(),
    };
    format!(
        "📎 {}{alt} ({}, {}; {})",
        f.name,
        f.kind,
        f.size_words,
        code(message, f)
    )
}

/// The text of a queued message, with the names of its files.
pub fn with_files(e: &OutboxEntry) -> String {
    let mut parts: Vec<String> = e.text.iter().filter(|t| !t.is_empty()).cloned().collect();
    parts.extend(e.files.iter().map(|f| format!("📎 {}", f.name)));
    parts.join(" ")
}

/// How far, in percent (rounded down, so 100 means done).
pub fn percent(p: &FileProgress) -> u64 {
    if p.total == 0 {
        0
    } else {
        (p.done.min(p.total) as u128 * 100 / p.total as u128) as u64
    }
}

/// One line that counts up on a terminal; silent in scripts.
struct Meter {
    what: &'static str,
    shown: Option<u64>,
    live: bool,
}

impl Meter {
    fn new(what: &'static str) -> Meter {
        Meter {
            what,
            shown: None,
            live: std::io::stdout().is_terminal(),
        }
    }

    fn show(&mut self, p: &FileProgress) {
        let now = percent(p);
        if self.live && p.total > 0 && self.shown != Some(now) {
            self.shown = Some(now);
            print!("\r{} {now} %", self.what);
            let _ = std::io::stdout().flush();
        }
    }

    fn done(&mut self) {
        if self.shown.take().is_some() {
            println!();
        }
    }
}

/// What `pooch send-file` was asked to send.
pub struct Send<'a> {
    /// Where.
    pub address: &'a str,
    /// The files.
    pub files: &'a [PathBuf],
    /// The message with them.
    pub text: &'a str,
    /// Descriptions, in the order of the files.
    pub describe: &'a [String],
    /// Send the exact bytes.
    pub keep_original: bool,
    /// Don't ask.
    pub yes: bool,
}

/// `pooch send-file`.
pub async fn send(client: &Client, which: Option<&str>, s: Send<'_>) -> Result<ExitCode, Failure> {
    if s.describe.len() > s.files.len() {
        return Err(error(
            "file.describe",
            "There are more descriptions than files.",
            "Give --describe once per file, in the same order.",
        ));
    }
    let o = open(client, which).await?;
    let mut files = Vec::new();
    let mut hidden_details = false;
    for (i, path) in s.files.iter().enumerate() {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let c = o.c.check_file(path, &name).await.map_err(|e| {
            Failure::Client(ClientError {
                message: format!("{}: {}", path.display(), e.message),
                ..e
            })
        })?;
        println!("{} ({}, {})", c.name, c.kind, c.size_words);
        if s.keep_original && c.cleanable {
            hidden_details = true;
            println!("  Sending the original: it may include details such as where it was taken.");
        } else if let Some(w) = &c.warning {
            hidden_details = true;
            println!("  {w}");
        }
        files.push(NewFile {
            path: path.clone(),
            name,
            keep_original: s.keep_original,
            alt: s.describe.get(i).filter(|d| !d.trim().is_empty()).cloned(),
        });
    }
    if hidden_details
        && !s.yes
        && std::io::stdin().is_terminal()
        && !crate::ui::ask_yes("Send anyway?", false)
    {
        println!("Nothing was sent.");
        o.c.close().await;
        return Ok(ExitCode::SUCCESS);
    }
    let log = target(&o, s.address).await?;
    let msg = NewMessage {
        text: s.text.into(),
        ..Default::default()
    };
    let q = o.c.post_files(&log, msg, files).await?;
    let mut status = q.status.clone();
    if o.online {
        let mut meter = Meter::new("Uploading…");
        let mut last = FileProgress::default();
        let mut moved = Instant::now();
        loop {
            status = o.c.wait_sent(q.item, Duration::from_millis(200)).await?;
            if !matches!(
                status,
                OutboxStatus::Sending { .. } | OutboxStatus::Sent { .. }
            ) {
                break;
            }
            let now =
                o.c.outbox()
                    .await?
                    .into_iter()
                    .find(|e| e.item == q.item)
                    .and_then(|e| e.upload)
                    .unwrap_or_default();
            if now != last {
                last = now;
                moved = Instant::now();
                meter.show(&last);
            }
            if moved.elapsed() > STALLED {
                break;
            }
        }
        meter.done();
    }
    report(&OutboxEntry { status, ..q }, "Sent");
    o.c.close().await;
    Ok(ExitCode::SUCCESS)
}

/// The files a name or code means, newest message first. A code is exact;
/// with a name, the newest message that has one wins.
fn find<'a>(messages: &'a [MessageItem], wanted: &str) -> Vec<(&'a MessageItem, &'a FileInfo)> {
    let all = || {
        messages
            .iter()
            .rev()
            .filter(|m| !m.deleted)
            .flat_map(|m| m.files.iter().map(move |f| (m, f)))
    };
    let by_code: Vec<_> = all().filter(|(m, f)| code(&m.id, f) == wanted).collect();
    if !by_code.is_empty() {
        return by_code;
    }
    let mut by_name: Vec<_> = all().filter(|(_, f)| f.name == wanted).collect();
    if let Some(newest) = by_name.first().map(|(m, _)| m.id.clone()) {
        by_name.retain(|(m, _)| m.id == newest);
    }
    by_name
}

/// `pooch save-file`.
pub async fn save(
    client: &Client,
    which: Option<&str>,
    address: &str,
    wanted: &str,
    folder: &Path,
) -> Result<ExitCode, Failure> {
    let o = open(client, which).await?;
    let page = o.c.messages(address, None, LOOK_BACK).await?;
    let found = find(&page.messages, wanted);
    let (m, f) = match found.as_slice() {
        [one] => *one,
        [] => {
            return Err(error(
                "not_found",
                format!("There's no file \"{wanted}\" in {}.", page.channel.label),
                format!(
                    "`pooch read {address}` lists files with a code: use the name or the code."
                ),
            ));
        }
        several => {
            let codes: Vec<String> = several.iter().map(|(m, f)| code(&m.id, f)).collect();
            return Err(error(
                "file.ambiguous",
                format!("More than one file is called \"{wanted}\"."),
                format!("Use one of these codes: {}", codes.join(", ")),
            ));
        }
    };
    let mut meter = Meter::new("Downloading…");
    let saved =
        o.c.save_file(&MessageRef::Id(m.id.clone()), f.index, folder, |p| {
            meter.show(p)
        })
        .await;
    meter.done();
    let saved = saved?;
    println!("Saved to {}.", saved.display());
    o.c.close().await;
    Ok(ExitCode::SUCCESS)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn file(index: usize, name: &str) -> FileInfo {
        FileInfo {
            index,
            id: "f".repeat(64),
            name: name.into(),
            extension: None,
            kind: "Picture".into(),
            size: 1_468_006,
            size_words: "1.4 MB".into(),
            picture: true,
            dims: None,
            alt: None,
            preview: None,
            here: false,
        }
    }

    fn message(id: &str, files: Vec<FileInfo>) -> MessageItem {
        MessageItem {
            id: id.repeat(64),
            author: Default::default(),
            ts: 0,
            text: String::new(),
            edited: false,
            deleted: false,
            removed_by: None,
            flagged: false,
            pending: false,
            reply_to: None,
            mentions: Vec::new(),
            mentions_you: false,
            reactions: Vec::new(),
            threads: Vec::new(),
            mine: false,
            trust: Vec::new(),
            files,
            files_note: None,
            private: None,
        }
    }

    #[test]
    fn a_name_finds_the_newest_file_and_a_code_an_exact_one() {
        let list = [
            message("a", vec![file(0, "cat.png")]),
            message("b", vec![file(0, "cat.png"), file(1, "dog.png")]),
            message("c", vec![file(0, "x.pdf"), file(1, "x.pdf")]),
        ];
        let ids = |w: &str| -> Vec<(char, usize)> {
            find(&list, w)
                .iter()
                .map(|(m, f)| (m.id.chars().next().unwrap(), f.index))
                .collect()
        };
        assert_eq!(ids("cat.png"), [('b', 0)]);
        assert_eq!(ids("aaaaaaaa-1"), [('a', 0)]);
        assert_eq!(ids("bbbbbbbb-2"), [('b', 1)]);
        // Two in one message: say which.
        assert_eq!(ids("x.pdf"), [('c', 0), ('c', 1)]);
        assert_eq!(ids("bird.png"), []);
    }

    #[test]
    fn files_read_naturally_in_a_list() {
        let mut f = file(1, "photo.jpg.exe");
        assert_eq!(
            line(&"ab".repeat(32), &f),
            "📎 photo.jpg.exe (Picture, 1.4 MB; abababab-2)"
        );
        f.alt = Some("a dog".into());
        assert!(line("ab", &f).contains("\"a dog\""));
    }

    #[test]
    fn a_percentage_never_says_done_early() {
        let p = |done, total| {
            percent(&FileProgress {
                done,
                total,
                ..Default::default()
            })
        };
        assert_eq!(p(0, 0), 0);
        assert_eq!(p(999, 1000), 99);
        assert_eq!(p(1000, 1000), 100);
        assert_eq!(p(u64::MAX, u64::MAX), 100);
    }
}
