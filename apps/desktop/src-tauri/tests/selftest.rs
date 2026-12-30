//! The `--self-test` routine (what the built binary runs without a
//! window) passes: create and host, post, save the recovery code, invite,
//! join, names and presence (spike 7), comparing numbers (spike 14), post
//! back, send a picture (spike 9), search (spike 11), a thread and a task
//! (spike 12), what notifications need (spike 13), getting back in on an
//! empty computer (spike 17), remove and ban (spike 10), close. The binary
//! itself prints no recovery code.

#![allow(clippy::unwrap_used)]

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_self_test_passes() {
    let dir = tempfile::tempdir().unwrap();
    let log = pooch_desktop::selftest::run(dir.path()).await.unwrap();
    assert_eq!(log.len(), 16, "{log:#?}");
    assert!(log[2].contains("recovery code"), "{log:#?}");
    assert!(log[9].contains("with the same bytes"), "{log:#?}");
    assert!(log[10].starts_with("search:"), "{log:#?}");
    assert!(log[11].starts_with("threads:"), "{log:#?}");
    assert!(log[12].starts_with("notifications:"), "{log:#?}");
    assert!(log[13].starts_with("recovery:"), "{log:#?}");
    assert!(log[14].starts_with("moderation:"), "{log:#?}");
    assert!(log[0].contains("hosts itself"), "{log:#?}");
    assert!(log[5].starts_with("names:"), "{log:#?}");
    assert!(log[6].starts_with("numbers compared:"), "{log:#?}");
    assert!(log[7].starts_with("presence:"), "{log:#?}");
}

/// Whether `text` has something like a code in it: two parts of four
/// letters and digits in capitals, with a dash between them.
fn has_code(text: &str) -> bool {
    let part = |w: &[u8]| {
        w.iter()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
    };
    text.as_bytes()
        .windows(9)
        .any(|w| part(&w[..4]) && w[4] == b'-' && part(&w[5..]))
}

/// What the app prints is its only log.
#[test]
fn the_app_prints_no_recovery_code() {
    let dir = tempfile::tempdir().unwrap();
    let app = env!("CARGO_BIN_EXE_pooch-desktop");
    // With as little stack for the main thread as Windows gives it, so that
    // running out of it shows here too.
    #[cfg(target_os = "linux")]
    let mut app = {
        let mut sh = std::process::Command::new("sh");
        sh.args(["-c", "ulimit -s 1024 && exec \"$0\" \"$@\"", app]);
        sh
    };
    #[cfg(not(target_os = "linux"))]
    let mut app = std::process::Command::new(app);
    let out = app
        .arg("--self-test")
        .arg(dir.path())
        .env("RUST_LOG", "trace")
        .env("RUST_BACKTRACE", "1")
        .output()
        .unwrap();
    let said = [out.stdout, out.stderr].map(|b| String::from_utf8_lossy(&b).into_owned());
    assert!(out.status.success(), "{said:?}");
    assert!(said[0].contains("ok: recovery:"), "{said:?}");
    // It would be noticed: the file has one.
    let file = dir
        .path()
        .join("usb-stick/Pooch recovery code for Self test.txt");
    assert!(has_code(&std::fs::read_to_string(file).unwrap()));
    assert!(!said.iter().any(|s| has_code(s)), "a code was printed");
}
