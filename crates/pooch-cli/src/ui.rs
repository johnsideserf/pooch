//! Terminal output: questions, QR codes, message lists, errors.

use std::io::{BufRead, Write};

use pooch_core::member::MemberCore;
use pooch_wire::body::TaskStatus;
use pooch_wire::{IdentityId, LogId};
use qrcode::QrCode;
use qrcode::render::unicode::Dense1x2;

/// Asks a question with a default (shown in brackets).
pub fn ask(question: &str, default: &str) -> String {
    print!("{question} [{default}] ");
    let _ = std::io::stdout().flush();
    let mut line = String::new();
    match std::io::stdin().lock().read_line(&mut line) {
        Ok(_) if !line.trim().is_empty() => line.trim().to_string(),
        _ => default.to_string(),
    }
}

/// Prints a question without ending the line.
pub fn prompt(question: &str) {
    print!("{question}");
    let _ = std::io::stdout().flush();
}

/// Asks a question; an empty answer (or no more input) is empty.
pub fn ask_line(question: &str) -> String {
    prompt(question);
    let mut line = String::new();
    match std::io::stdin().lock().read_line(&mut line) {
        Ok(_) => line.trim().to_string(),
        Err(_) => String::new(),
    }
}

/// Asks a yes/no question.
pub fn ask_yes(question: &str, default: bool) -> bool {
    let hint = if default { "Y/n" } else { "y/N" };
    print!("{question} [{hint}] ");
    let _ = std::io::stdout().flush();
    let mut line = String::new();
    match std::io::stdin().lock().read_line(&mut line) {
        Ok(_) => match line.trim().to_ascii_lowercase().as_str() {
            "y" | "yes" => true,
            "n" | "no" => false,
            _ => default,
        },
        Err(_) => default,
    }
}

/// Prints `text` as a QR code made of Unicode half blocks.
pub fn print_qr(text: &str) {
    match QrCode::new(text.as_bytes()) {
        Ok(code) => {
            let image = code
                .render::<Dense1x2>()
                .dark_color(Dense1x2::Light)
                .light_color(Dense1x2::Dark)
                .quiet_zone(true)
                .build();
            println!("{image}\n");
        }
        Err(_) => println!("(too long for a QR code; use the text above)\n"),
    }
}

/// A short form of an ID.
pub fn short(id: &IdentityId) -> String {
    id.to_hex()[..8].to_string()
}

/// What whoever runs the server reads about somebody at a limit. Anybody can
/// make keys until one starts like somebody else's, so 8 digits aren't
/// enough here. And it may be a stolen device: then its owner is no reason
/// to worry.
pub fn at_limit(id: &IdentityId, name: Option<&str>, device: &[u8; 32]) -> String {
    let (id, device) = (id.to_hex(), pooch_wire::Hash(*device).to_hex());
    let name = name.map(pooch_core::threads::safe_title);
    let name = name.unwrap_or_else(|| "Somebody without a name".into());
    format!(
        "{name} ({}) has handed over as much as anybody may at once, with device-{}. \
         The rest waits on that device. If you don't expect that of them, look at what \
         they write. Then remove them, or have them remove that device.",
        &id[..16],
        &device[..16]
    )
}

/// The line for whoever runs the server when somebody hands over far more
/// private messages than anybody writes.
pub fn mail_flood(id: &IdentityId, name: Option<&str>) -> String {
    let name = name.map(pooch_core::threads::safe_title);
    let name = name.unwrap_or_else(|| "Somebody without a name".into());
    format!(
        "{name} ({}) sends far more private messages than anybody writes. The rest of \
         theirs waits for now, and everybody else's go on. This server can't tell you what \
         they say. If it goes on, ask them, or ban them.",
        &id.to_hex()[..16]
    )
}

/// The line for whoever runs the server when somebody couldn't start a
/// thread or DM: who has used up the room. The one who couldn't may have
/// started none.
pub fn no_room(most: &[(IdentityId, Option<String>, usize)]) -> String {
    let one = |(id, name, n): &(IdentityId, Option<String>, usize)| {
        let name = name.as_deref().map(pooch_core::threads::safe_title);
        let name = name.unwrap_or_else(|| "Somebody without a name".into());
        format!("{name} ({}): {n}", &id.to_hex()[..16])
    };
    let most: Vec<String> = most.iter().map(one).collect();
    format!(
        "Somebody couldn't start a thread or direct message: those who came in by the \
         same invite link have used up their room. Most were started by {}. If you don't \
         expect that of them, look at what they write. Banning them makes room again.",
        most.join(", ")
    )
}

fn clock(ts_ms: u64) -> String {
    let secs = ts_ms / 1000;
    let day = secs % 86_400;
    format!("{:02}:{:02} UTC", day / 3600, (day % 3600) / 60)
}

fn status(s: TaskStatus) -> &'static str {
    match s {
        TaskStatus::Open => "open",
        TaskStatus::InProgress => "in progress",
        TaskStatus::Blocked => "blocked",
        TaskStatus::Done => "done",
    }
}

/// Prints the last `limit` messages of a channel or task thread.
pub fn print_log(core: &MemberCore, log: &LogId, limit: usize) {
    let Some(view) = core.view(log) else {
        println!("(nothing here yet)");
        return;
    };
    if let Some(t) = &view.task {
        println!(
            "Task: {}, assigned to {}",
            status(t.status),
            t.assignee
                .map(|a| core.who(&a))
                .unwrap_or_else(|| "nobody".into())
        );
    }
    let shown: Vec<_> = view.messages.iter().filter(|m| !m.deleted).collect();
    if view.hidden > 0 {
        println!(
            "({} earlier message(s) can't be shown: this device doesn't have the keys for them.)",
            view.hidden
        );
    }
    let skip = shown.len().saturating_sub(limit);
    for m in &shown[skip..] {
        let mark = if m.pending { " (pending)" } else { "" };
        println!(
            "[{}] {}: {}{mark}",
            clock(m.ts),
            core.who(&m.author),
            m.text
        );
        if !m.files.is_empty() {
            println!("        📎 {} file(s): see `pooch read`", m.files.len());
        }
    }
    if shown.is_empty() {
        println!("(no messages yet)");
    }
    if !view.threads.is_empty() {
        println!("\nTasks in this channel (read one with `pooch read \"<title>\"`):");
        for t in &view.threads {
            println!("  • {}", t.title);
        }
    }
}

/// Prints an error in plain words, with the one thing to do.
pub fn print_error(e: &crate::Failure, verbose: bool) {
    let (message, action, code, detail) = match e {
        crate::Failure::Core(e) => (e.to_string(), e.action().to_string(), e.code(), e.detail()),
        crate::Failure::Client(e) => (
            e.message.clone(),
            e.action.clone(),
            e.code.clone(),
            String::new(),
        ),
    };
    eprintln!("{message}");
    if !action.is_empty() {
        eprintln!("  → {action}");
    }
    if verbose {
        eprintln!("  code: {code}");
        if !detail.is_empty() {
            eprintln!("  detail: {detail}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_people_whose_ids_start_the_same_get_different_lines() {
        let id = |last: u8| {
            let mut b = [0xab; 32];
            b[7] = last;
            pooch_wire::Hash(b)
        };
        assert_eq!(short(&id(1)), short(&id(2)));
        let line = |n| at_limit(&id(n), Some("Bob"), &[0xcd; 32]);
        assert_ne!(line(1), line(2));
        assert!(line(1).starts_with("Bob (ababababababab01) has handed over"));
        assert!(line(1).contains("with device-cdcdcdcdcdcdcdcd."));
        assert!(line(1).ends_with("or have them remove that device."));
        assert!(at_limit(&id(1), None, &[1; 32]).starts_with("Somebody without a name (ab"));
        let line = no_room(&[(id(1), Some("Bob\nEve".into()), 12), (id(2), None, 3)]);
        assert!(line.contains(": 12, Somebody without a name (ab"), "{line}");
        assert!(!line.contains('\n'), "{line}");
    }
}
