//! `pooch search` and `pooch files` (spike 11), run for real: nobody has
//! to be reachable for them.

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

#[test]
fn search_and_files_work_with_nobody_there() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("search-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // The host runs for a moment, to found the community, then stops.
    let mut host = command()
        .arg("--data-dir")
        .arg(&dir)
        .args(["host", "--yes", "--local", "--name", "pack"])
        .args(["--your-name", "Ana", "--run-for", "20"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    // The owner's profile is there once the host is up.
    let mut said = (false, String::new());
    for _ in 0..60 {
        said = run(&dir, &["say", "general", "Crème brûlée on Friday"]);
        if said.0 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
    assert!(said.0, "{}", said.1);
    ok(&dir, &["say", "general", "nothing special"]);
    let _ = host.kill();
    let _ = host.wait();

    let found = ok(&dir, &["search", "creme", "fri"]);
    assert!(found.contains("Crème brûlée on Friday"), "{found}");
    assert!(found.contains("#general"), "{found}");
    assert!(!found.contains("nothing special"), "{found}");
    assert!(!found.contains("Can't reach"), "didn't try: {found}");
    let found = ok(&dir, &["search", "--from", "ana", "--in", "general"]);
    assert!(found.contains("nothing special") && found.contains("Crème"));
    let one = ok(&dir, &["search", "--from", "me", "--limit", "1"]);
    assert!(one.contains("nothing special") && one.contains("The newest 1 of"));
    assert!(ok(&dir, &["search", "giraffe"]).contains("Nothing found."));
    assert!(ok(&dir, &["search", "--files"]).contains("Nothing found."));
    let (worked, text) = run(&dir, &["search", "x", "--from", "zoe"]);
    assert!(!worked && text.contains("Nobody here is called"), "{text}");

    let kept = ok(&dir, &["files"]);
    assert!(kept.contains("of at most 2"), "{kept}");
    let kept = ok(&dir, &["files", "--limit", "5", "--clear"]);
    assert!(kept.contains("Cleared.") && kept.contains("of at most 5"));
    assert!(!run(&dir, &["files", "--limit", "0"]).0);
    let _ = std::fs::remove_dir_all(&dir);
}
