//! MLS state on disk (spike 5): `mls.kv`, the incremental store behind
//! openmls's `StorageProvider`. Round trip through a restart, owner-only
//! permissions, a torn write cut off on open, and profiles from other
//! versions refused in plain words. (Kill points between the state write and
//! the entry send are in `tests/outbox.rs`.)

#![allow(clippy::unwrap_used)]

use std::io::Write;

use pooch_core::memnet::MemCommunity;
use pooch_wire::LogId;

fn community(seed: u64) -> (tempfile::TempDir, MemCommunity, LogId) {
    let dir = tempfile::tempdir().unwrap();
    let mut c = MemCommunity::new(dir.path(), "pack", seed).unwrap();
    let link = c.invite(None).unwrap();
    c.join("bob", &link, None).unwrap();
    let general = c.node("bob").unwrap().core.channel("general").unwrap();
    c.wait_can_post("bob", &general, 2000).unwrap();
    (dir, c, general)
}

fn say_and_check(c: &mut MemCommunity, who: &str, log: LogId, text: &str) {
    c.wait_can_post(who, &log, 3000).unwrap();
    c.node(who)
        .unwrap()
        .core
        .queue(
            log,
            pooch_core::send::Draft::Message {
                text: text.into(),
                reply_to: None,
                mentions: Vec::new(),
            },
        )
        .unwrap();
    c.run_until(3000, |c| c.nodes[who].core.outbox().is_empty())
        .unwrap();
    c.settle(2000).unwrap();
    let v = c.node("owner").unwrap().core.view(&log).unwrap();
    assert!(v.messages.iter().any(|m| m.text == text), "{text}");
}

#[test]
fn state_survives_a_restart_in_mls_kv() {
    let (_d, mut c, general) = community(101);
    let dir = c.node("bob").unwrap().dir.clone();
    assert!(dir.join("mls.kv").exists());
    let epoch = |c: &MemCommunity| {
        let b = &c.nodes["bob"].core;
        b.groups().post_epoch(b.store(), &general)
    };
    let before = epoch(&c);
    assert!(before.is_some());
    // Restart cut off from the network: one local step (the engine
    // rebuilds its view of the ordered Commits) and bob is at the same
    // epoch, from disk alone.
    c.cut("bob").unwrap();
    c.restart("bob").unwrap();
    c.step().unwrap();
    assert_eq!(epoch(&c), before);
    c.reconnect("bob");
    say_and_check(&mut c, "bob", general, "after restart");
}

#[cfg(unix)]
#[test]
fn mls_kv_is_owner_only() {
    use std::os::unix::fs::PermissionsExt;
    let (_d, mut c, _general) = community(102);
    for who in ["owner", "bob"] {
        let dir = c.node(who).unwrap().dir.clone();
        for f in ["mls.kv", "outbox.kv"] {
            let p = dir.join(f);
            if !p.exists() {
                continue;
            }
            let mode = std::fs::metadata(&p).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "{who} {f}");
        }
    }
    let host = c.host_dir.join("mls.kv");
    let mode = std::fs::metadata(&host).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600, "host mls.kv");
}

#[test]
fn a_torn_write_is_cut_off_and_the_group_still_works() {
    let (_d, mut c, general) = community(103);
    let dir = c.node("bob").unwrap().dir.clone();
    c.go_offline("bob").unwrap();
    // A crash in the middle of writing a transaction: a frame header that
    // promises more bytes than follow.
    let mut f = std::fs::OpenOptions::new()
        .append(true)
        .open(dir.join("mls.kv"))
        .unwrap();
    f.write_all(&[0xff, 0x00, 0x00, 0x10, 0x01, 0x02, 0x03])
        .unwrap();
    drop(f);
    c.come_back("bob").unwrap();
    say_and_check(&mut c, "bob", general, "after a torn write");
}

/// Every file under `dir` with what is in it.
fn all_files(dir: &std::path::Path) -> std::collections::BTreeMap<std::path::PathBuf, Vec<u8>> {
    let mut out = std::collections::BTreeMap::new();
    for f in std::fs::read_dir(dir).unwrap() {
        let p = f.unwrap().path();
        if p.is_dir() {
            out.extend(all_files(&p));
        } else {
            out.insert(p.clone(), std::fs::read(&p).unwrap());
        }
    }
    out
}

/// A member's and a host's folder from another version: refused in plain
/// words, and nothing in it is touched, not even by a recovery or a join.
#[test]
fn a_profile_from_another_version_is_refused_and_left_alone() {
    let (d, mut c, _general) = community(104);
    let link = c.invite(None).unwrap();
    let bob = c.node("bob").unwrap().dir.clone();
    let host = c.host_dir.clone();
    let code = c.owner_code().clone();
    let server = c.address().unwrap();
    drop(c);
    let owner = host.parent().unwrap().join("me");
    for dir in [&bob, &host, &owner] {
        let file = dir.join("profile.json");
        let now = std::fs::read_to_string(&file).unwrap();
        assert!(now.contains("\"version\": 2"), "{now}");
        for (version, code, words) in [
            // What builds from before spike 17 wrote.
            ("1", "profile.old_format", "older test version"),
            ("3", "input.cannot", "newer version"),
        ] {
            let other = now.replace("\"version\": 2", &format!("\"version\": {version}"));
            std::fs::write(&file, other).unwrap();
            let before = all_files(d.path());
            let e = pooch_core::profile::Profile::open(dir).unwrap_err();
            assert_eq!(e.code(), code, "{e}");
            assert!(e.to_string().contains(words), "{e}");
            assert!(e.to_string().contains("Nothing in it was changed"), "{e}");
            assert!(!e.action().is_empty());
            assert!(all_files(d.path()) == before, "{version}: {dir:?}");
        }
        std::fs::write(&file, &now).unwrap();
        // Settings that this version couldn't even read.
        std::fs::write(&file, "{\"version\": 1}").unwrap();
        let e = pooch_core::profile::Profile::open(dir).unwrap_err();
        assert_eq!(e.code(), "profile.old_format", "{e}");
        std::fs::write(&file, now.replace("\"version\": 2", "\"version\": 1")).unwrap();
    }
    // The ways that write to a folder without opening it first.
    let before = all_files(d.path());
    let e = pooch_core::recovery::Recovery::new(d.path(), server, &code).unwrap_err();
    assert_eq!(e.code(), "profile.old_format", "{e}");
    let who = pooch_core::net::JoinAs::Person {
        device_name: "laptop".into(),
    };
    let rt = tokio::runtime::Runtime::new().unwrap();
    let limit = std::time::Duration::from_secs(5);
    let e = rt.block_on(pooch_core::net::join(d.path(), &link, who, limit));
    assert_eq!(e.unwrap_err().code(), "profile.old_format");
    assert!(all_files(d.path()) == before);
}
