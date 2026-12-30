//! `pooch thread` and `pooch task` (spike 12), run for real: with the
//! community reachable, and with nobody there.

#![allow(clippy::unwrap_used)]

use std::path::Path;
use std::process::{Command, Stdio};

/// `pooch`, with as little stack for its main thread as Windows gives it.
fn command() -> Command {
    let bin = env!("CARGO_BIN_EXE_pooch");
    if cfg!(unix) {
        let mut c = Command::new("sh");
        c.args(["-c", "ulimit -s 1024 && exec \"$0\" \"$@\"", bin]);
        c
    } else {
        Command::new(bin)
    }
}

fn run(data: &Path, args: &[&str]) -> (bool, String) {
    let o = command()
        .arg("--data-dir")
        .arg(data)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let text = [o.stdout, o.stderr].map(|b| String::from_utf8_lossy(&b).into_owned());
    (o.status.success(), text.concat())
}

fn ok(data: &Path, args: &[&str]) -> String {
    let (ok, text) = run(data, args);
    assert!(ok, "pooch {args:?} failed:\n{text}");
    text
}

/// The first word of the line that has `text` in it.
fn id_of(listing: &str, text: &str) -> String {
    let line = listing.lines().find(|l| l.contains(text)).unwrap();
    line.split_whitespace().next().unwrap().to_string()
}

#[test]
fn threads_and_tasks_with_and_without_the_community() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("tasks-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut host = command()
        .arg("--data-dir")
        .arg(&dir)
        .args(["host", "--yes", "--local", "--name", "pack"])
        .args(["--your-name", "Ana", "--run-for", "60"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let mut said = (false, String::new());
    for _ in 0..60 {
        said = run(&dir, &["say", "general", "Shall we paint the shed?"]);
        if said.0 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
    assert!(said.0, "{}", said.1);

    // A thread, with a title from the message; then a task out of it.
    let id = id_of(&ok(&dir, &["read", "general", "--ids"]), "paint the shed");
    let text = ok(&dir, &["thread", "open", "general", &id]);
    assert!(text.contains("Started the thread \"Shall we paint the shed?\"."));
    ok(&dir, &["say", "Shall we paint the shed?", "Blue!"]);
    let list = ok(&dir, &["thread", "list", "general"]);
    assert!(list.contains("(1 reply, last by you at "), "{list}");
    assert!(!list.contains("[open]"), "{list}");
    let (worked, text) = run(&dir, &["task", "due", "Shall we paint the shed?", "none"]);
    assert!(!worked && text.contains("isn't a task"), "{text}");
    ok(&dir, &["task", "start", "Shall we paint the shed?"]);

    // From here on nobody is there.
    let _ = host.kill();
    let _ = host.wait();
    let text = ok(&dir, &["task", "open", "general", "Buy paint"]);
    assert!(
        text.contains("Opened task \"Buy paint\"") && text.contains("Queued"),
        "{text}"
    );
    ok(&dir, &["task", "due", "Buy paint", "2020-02-29"]);
    ok(&dir, &["task", "assign", "Buy paint", "me"]);
    ok(&dir, &["say", "Buy paint", "The matt one"]);
    let (worked, text) = run(&dir, &["task", "due", "Buy paint", "2021-02-29"]);
    assert!(!worked && text.contains("isn't a date"), "{text}");

    let board = ok(&dir, &["task", "board", "general"]);
    let lines: Vec<&str> = board.lines().map(str::trim).collect();
    let at = |what: &str| lines.iter().position(|l| l.contains(what)).unwrap();
    assert!(at("Open (1)") < at("Buy paint"), "{board}");
    assert!(at("Buy paint") < at("In progress (1)"), "{board}");
    assert!(at("In progress (1)") < at("Shall we paint"), "{board}");
    assert!(at("Shall we paint") < at("Blocked (0)"), "{board}");
    assert!(
        board.contains("(you, due 2020-02-29 (OVERDUE), "),
        "{board}"
    );
    let mine = ok(&dir, &["task", "board", "general", "--mine"]);
    assert!(
        mine.contains("Buy paint") && !mine.contains("Shall we"),
        "{mine}"
    );

    // A second task with the same title: Pooch asks which.
    ok(&dir, &["task", "open", "general", "Buy paint"]);
    let (worked, text) = run(&dir, &["task", "done", "Buy paint"]);
    assert!(!worked, "{text}");
    assert!(
        text.contains("More than one thread is called \"Buy paint\""),
        "{text}"
    );
    let first = id_of(
        &ok(&dir, &["task", "board", "general", "--mine"]),
        "Buy paint",
    );
    assert!(text.contains(&first), "{text}");
    ok(&dir, &["task", "done", &first]);
    let board = ok(&dir, &["task", "board", "general"]);
    assert!(
        board.contains("Open (1)") && board.contains("Done (1)"),
        "{board}"
    );
    let waiting = ok(&dir, &["outbox"]);
    assert!(waiting.contains("thread \"Buy paint\""), "{waiting}");
    let _ = std::fs::remove_dir_all(&dir);
}
