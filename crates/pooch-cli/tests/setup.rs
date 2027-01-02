//! What `pooch host` offers when it starts a community.

#![allow(clippy::unwrap_used)]

use std::path::Path;
use std::process::{Command, Output, Stdio};

fn host(data: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_pooch"))
        .arg("--data-dir")
        .arg(data)
        .arg("host")
        .args(args)
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

/// What only counts for a new community must not be swallowed for one that
/// exists: somebody would wait for people who can't come.
#[test]
fn what_an_existing_community_cant_take_is_named() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("again-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let run = |args: &[&str]| {
        let mut all = vec!["--yes", "--run-for", "1"];
        all.extend(args);
        let o = host(&dir, &all);
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        String::from_utf8_lossy(&o.stdout).into_owned()
    };
    let relay = ["--backup-relay", "http://127.0.0.1:9"];
    assert!(!run(&["--local", relay[0], relay[1]]).contains("Ignored"));
    let said = run(&relay);
    assert!(said.contains("Ignored: --backup-relay. "), "{said}");
    assert!(!run(&[]).contains("Ignored"));

    // An address that can't be right is refused before anything starts.
    let o = host(&dir, &["--yes", "--public-address", "192.168.1.20"]);
    assert!(!o.status.success());
    let said = String::from_utf8_lossy(&o.stderr);
    assert!(said.contains("isn't a public address"), "{said}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Nothing deletes old messages yet, so Pooch mustn't take an answer that
/// sounds as if something did.
#[test]
fn hosting_promises_no_end_for_messages() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("setup-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    let help = host(&dir, &["--help"]);
    assert!(help.status.success());
    let text = String::from_utf8_lossy(&help.stdout).to_lowercase();
    assert!(text.contains("--history"), "{text}");
    for word in ["retention", "days", "keep messages"] {
        assert!(!text.contains(word), "{word:?} in: {text}");
    }

    let args = ["--yes", "--local", "--run-for", "1", "--retention", "30"];
    let o = host(&dir, &args);
    assert!(!o.status.success());
    let said = String::from_utf8_lossy(&o.stderr);
    assert!(said.contains("--retention"), "{said}");
    assert!(!dir.join("communities").exists(), "nothing was started");
    let _ = std::fs::remove_dir_all(&dir);
}
