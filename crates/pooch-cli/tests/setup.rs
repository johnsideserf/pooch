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
