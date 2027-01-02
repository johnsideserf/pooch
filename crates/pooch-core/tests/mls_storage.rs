//! MLS state on disk (spike 5): `mls.kv`, the incremental store behind
//! openmls's `StorageProvider`. Round trip through a restart, owner-only
//! permissions, a torn write cut off on open, and profiles from other
//! versions refused in plain words. (Kill points between the state write and
//! the entry send are in `tests/outbox.rs`.)

#![allow(clippy::unwrap_used)]

use std::io::Write;
use std::sync::atomic::{AtomicU64, Ordering};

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

/// Every file under `dir` with what is in it. But for the lock files, which
/// are empty: on Windows nobody can read one while Pooch holds it.
fn all_files(dir: &std::path::Path) -> std::collections::BTreeMap<std::path::PathBuf, Vec<u8>> {
    let mut out = std::collections::BTreeMap::new();
    for f in std::fs::read_dir(dir).unwrap() {
        let p = f.unwrap().path();
        if p.is_dir() {
            out.extend(all_files(&p));
        } else if p.ends_with("lock") {
            assert_eq!(std::fs::metadata(&p).unwrap().len(), 0);
        } else {
            out.insert(p.clone(), std::fs::read(&p).unwrap());
        }
    }
    out
}

/// How far Bob's clock is ahead (ms).
static AHEAD: AtomicU64 = AtomicU64::new(0);

fn bobs_clock() -> u64 {
    pooch_core::entries::now_ms() + AHEAD.load(Ordering::Relaxed)
}

/// Whether `data` has the key `private`, as it is or the way openmls's
/// values are stored (JSON: a list of numbers).
fn has_key(data: &[u8], private: &[u8]) -> bool {
    let list: Vec<String> = private.iter().map(u8::to_string).collect();
    let list = list.join(",").into_bytes();
    let has = |x: &[u8]| data.windows(x.len()).any(|w| w == x);
    has(private) || has(&list)
}

/// The private key of a key package that was replaced long ago is nowhere in
/// the person's folder any more, not even in what a file no longer uses.
#[test]
fn an_old_private_key_is_gone_from_the_disk() {
    let (d, mut c, general) = community(105);
    let dir = c.node("bob").unwrap().dir.clone();
    let private = {
        let records = c.node("bob").unwrap().core.groups().engine().records();
        let mut r = pooch_wire::codec::Dec::new(&records[&b"p"[..]]);
        assert!(r.array_any().unwrap() > 0);
        r.array_of(4).unwrap();
        r.bytes().unwrap();
        r.bytes().unwrap().to_vec()
    };
    let holding = |private: &[u8]| {
        let mut files = all_files(d.path());
        files.retain(|_, data| has_key(data, private));
        files.into_keys().collect::<Vec<_>>()
    };
    assert_eq!(holding(&private), [dir.join("mls.kv")]);
    c.node("bob").unwrap().core.set_clock(bobs_clock);
    let mut gone_after = 0;
    for round in 1..=20 {
        AHEAD.fetch_add(10 * 24 * 3_600_000, Ordering::Relaxed);
        for _ in 0..40 {
            c.step().unwrap();
        }
        c.settle(2000).unwrap();
        let records = c.node("bob").unwrap().core.groups().engine().records();
        if gone_after == 0 && !has_key(&records[&b"p"[..]], &private) {
            // At once, not when the file happens to be written anew.
            gone_after = round;
            assert!(holding(&private).is_empty(), "{:?}", holding(&private));
        }
    }
    assert_eq!(gone_after, 12);
    let kept = |c: &mut MemCommunity| {
        let groups = c.node("bob").unwrap().core.groups();
        groups.engine().key_packages_kept()
    };
    assert!(holding(&private).is_empty(), "{:?}", holding(&private));
    let before = kept(&mut c);
    assert!((4..=5).contains(&before), "{before}");
    // And what is left is whole.
    c.restart("bob").unwrap();
    c.node("bob").unwrap().core.set_clock(bobs_clock);
    assert_eq!(kept(&mut c), before);
    say_and_check(&mut c, "bob", general, "still here");
}

/// How far the owner's clock is ahead (ms), in the next test.
static OWNERS: AtomicU64 = AtomicU64::new(0);

fn owners_clock() -> u64 {
    pooch_core::entries::now_ms() + OWNERS.load(Ordering::Relaxed)
}

/// What was kept for rolling back is gone from the file after 72 hours, not
/// just marked as deleted in it.
#[test]
fn an_old_copy_for_rolling_back_is_gone_from_the_disk() {
    let (_d, mut c, _general) = community(107);
    let owner = &mut c.node("owner").unwrap();
    // (The others keep theirs, and the tree is the same for everybody.)
    let dir = owner.dir.clone();
    let owner = &mut owner.core;
    owner.set_clock(owners_clock);
    let records = owner.groups().engine().records();
    let of = |part: &[u8]| {
        let mut all = records.clone();
        all.retain(|k, _| k.starts_with(b"g/") && k[34..].starts_with(part));
        all
    };
    // What only the copies have: the keys of the epoch before, and the tree.
    let live: Vec<_> = of(b"/s/").into_values().collect();
    let mut copies: Vec<_> = of(b"/c/").into_values().collect();
    copies.retain(|v| v.len() > 100 && !live.contains(v));
    let on_disk = || {
        let files = all_files(&dir);
        let has = |x: &[u8]| {
            let mut all = files.values();
            all.any(|f| f.windows(x.len()).any(|w| w == x))
        };
        copies.iter().filter(|x| has(x)).count()
    };
    assert!(copies.len() > 2, "{}", copies.len());
    assert_eq!(on_disk(), copies.len());
    // (Ten minutes after the clock leapt.)
    for ms in [4 * 24 * 3_600_000, 10 * 60_000] {
        OWNERS.fetch_add(ms, Ordering::Relaxed);
        for _ in 0..40 {
            c.step().unwrap();
        }
        c.settle(2000).unwrap();
    }
    assert_eq!(on_disk(), 0);
}

/// How far the owner's clock is ahead (ms), in the next test.
static ALONE: AtomicU64 = AtomicU64::new(0);

fn alone_clock() -> u64 {
    pooch_core::entries::now_ms() + ALONE.load(Ordering::Relaxed)
}

/// The owner bans Carl without a connection, and the app takes him out of
/// the group by itself. Then the end of the app's log can't be read for a
/// while. Without a connection the app can't know if anybody has that end:
/// it must not give up its own Commit, which it could never follow again.
#[test]
fn a_damaged_log_without_a_connection_loses_no_commit() {
    let (_d, mut c, general) = community(108);
    let link = c.invite(None).unwrap();
    c.join("carl", &link, None).unwrap();
    c.settle(2000).unwrap();
    let carl = c.identity("carl").unwrap();
    let dir = c.node("owner").unwrap().dir.clone();
    let log_files = |dir: &std::path::Path| {
        let mut files = all_files(dir);
        files.retain(|f, _| f.extension().is_some_and(|x| x == "log"));
        files
    };
    c.cut("owner").unwrap();
    let start = |c: &mut MemCommunity| {
        c.node("owner").unwrap().core.set_clock(alone_clock);
    };
    start(&mut c);
    let before = log_files(&dir);
    assert!(!before.is_empty(), "{:?}", all_files(&dir).keys());
    let owner = &mut c.node("owner").unwrap().core;
    owner.ban_member(carl, Default::default()).unwrap();
    let later = |c: &mut MemCommunity, ms: u64| {
        for _ in 0..4 {
            ALONE.fetch_add(ms / 4, Ordering::Relaxed);
            for _ in 0..40 {
                c.step().unwrap();
            }
        }
    };
    later(&mut c, 60_000);
    let group = pooch_group::GroupKind::Channel(general);
    let leaves = |c: &mut MemCommunity| {
        let groups = c.node("owner").unwrap().core.groups();
        groups.engine().leaves(group).len()
    };
    assert_eq!(leaves(&mut c), 3, "server, owner and bob");
    let write = |files: &std::collections::BTreeMap<std::path::PathBuf, Vec<u8>>| {
        for (f, data) in files {
            std::fs::write(f, data).unwrap();
        }
    };
    c.go_offline("owner").unwrap();
    let after = log_files(&dir);
    assert_ne!(before, after);
    write(&before);
    c.come_back("owner").unwrap();
    c.cut("owner").unwrap();
    start(&mut c);
    later(&mut c, 60_000);
    c.go_offline("owner").unwrap();
    write(&after);
    c.come_back("owner").unwrap();
    start(&mut c);
    c.reconnect("owner");
    c.settle(3000).unwrap();
    say_and_check(&mut c, "owner", general, "all there again");
}

/// How far the clocks of the owner and of Bob are ahead (ms), in the next
/// test.
static BOTH: AtomicU64 = AtomicU64::new(0);

fn both_clocks() -> u64 {
    pooch_core::entries::now_ms() + BOTH.load(Ordering::Relaxed)
}

/// Without a connection, Bob's app makes two Commits, and then it has to go
/// back behind them. What it had prepared for the second is set aside, in
/// the file as well, and gone from there 72 hours later, not just marked as
/// deleted.
#[test]
fn a_prepared_commit_that_was_set_aside_is_gone_from_the_disk() {
    let (_d, mut c, _general) = community(109);
    for who in ["carl", "dora", "erin"] {
        let link = c.invite(None).unwrap();
        c.join(who, &link, None).unwrap();
    }
    let bob = c.identity("bob").unwrap();
    let owner = &mut c.node("owner").unwrap().core;
    owner.set_role(bob, pooch_wire::body::Role::Admin).unwrap();
    c.settle(3000).unwrap();
    for who in ["owner", "bob"] {
        c.cut(who).unwrap();
        c.node(who).unwrap().core.set_clock(both_clocks);
    }
    let later = |c: &mut MemCommunity, ms: u64| {
        for _ in 0..4 {
            BOTH.fetch_add(ms / 4, Ordering::Relaxed);
            for _ in 0..40 {
                c.step().unwrap();
            }
        }
    };
    for (who, whom) in [("owner", "carl"), ("bob", "dora"), ("bob", "erin")] {
        let whom = c.identity(whom).unwrap();
        let app = &mut c.node(who).unwrap().core;
        app.ban_member(whom, Default::default()).unwrap();
        later(&mut c, 60_000);
    }
    let aside = |c: &mut MemCommunity| {
        let mut all = c.node("bob").unwrap().core.groups().engine().records();
        all.retain(|k, _| k.starts_with(b"a/") || k.starts_with(b"b/"));
        all
    };
    assert!(aside(&mut c).is_empty());
    // Bob hears of what the owner did, and that counts for more.
    let store = c.node("owner").unwrap().core.store();
    let mut theirs = store.display_order(&store.community()).unwrap();
    theirs.extend(store.display_order(&store.key_log()).unwrap());
    for id in theirs {
        c.hand_over("owner", "bob", &id).unwrap();
    }
    later(&mut c, 1000);
    let kept = aside(&mut c);
    assert_eq!(kept.keys().filter(|k| k.starts_with(b"a/")).count(), 1);
    let dir = c.node("bob").unwrap().dir.clone();
    // What it had prepared for the second Commit, the secrets of the next
    // epoch with it: that was in the file before, in a copy under another
    // name. (The secrets of the epoch before it stay: they are what was
    // prepared for the first Commit, and that belongs to the one copy that
    // is kept while Bob is alone.)
    let mut state = kept.iter().filter(|(k, _)| k.starts_with(b"b/"));
    let (_, prepared) = state
        .find(|(k, _)| k[2 + 32 + 32..].starts_with(b"GroupState"))
        .unwrap();
    assert!(prepared.len() > 1000);
    let on_disk = || {
        let files = all_files(&dir);
        let mut all = files.values();
        all.any(|f| f.windows(prepared.len()).any(|w| *w == **prepared))
    };
    assert!(on_disk());
    let all = |c: &mut MemCommunity| c.node("bob").unwrap().core.groups().engine().records();
    let before = all(&mut c);
    c.restart("bob").unwrap();
    assert!(all(&mut c) == before, "something wasn't saved");
    c.node("bob").unwrap().core.set_clock(both_clocks);
    later(&mut c, 70 * 3_600_000);
    assert!(aside(&mut c) == kept);
    later(&mut c, 3 * 3_600_000);
    later(&mut c, 11 * 60_000);
    assert!(aside(&mut c).is_empty());
    assert!(!on_disk());
}

/// A crash while the file was written anew left the half of it, with keys
/// that are deleted later. It goes when the app starts the next time.
#[test]
fn half_a_state_file_is_gone_after_a_start() {
    let (_d, mut c, general) = community(106);
    let dir = c.node("bob").unwrap().dir.clone();
    let half = dir.join(".mls.kv.tmp-0123456789ab");
    std::fs::write(&half, b"keys").unwrap();
    c.restart("bob").unwrap();
    assert!(!half.exists());
    say_and_check(&mut c, "bob", general, "after that");
}

/// `pooch doctor` says the same about such a community as opening it does,
/// and looks for no other reason: not the network, and not a firewall.
#[test]
fn the_doctor_says_that_a_community_is_from_an_older_version() {
    let (_d, c, _general) = community(105);
    let host = c.host_dir.clone();
    drop(c);
    let data = tempfile::tempdir().unwrap();
    let id = "ab".repeat(32);
    for (from, to) in [
        (host.clone(), pooch_store::paths::host_dir(data.path(), &id)),
        (
            host.parent().unwrap().join("me"),
            pooch_store::paths::me_dir(data.path(), &id),
        ),
    ] {
        std::fs::create_dir_all(&to).unwrap();
        for e in std::fs::read_dir(&from).unwrap().flatten() {
            if e.path().is_file() {
                std::fs::copy(e.path(), to.join(e.file_name())).unwrap();
            }
        }
        let file = to.join("profile.json");
        let mut old: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        old["version"] = (old["version"].as_u64().unwrap() - 1).into();
        std::fs::write(&file, serde_json::to_vec_pretty(&old).unwrap()).unwrap();
    }
    let facts = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(pooch_core::doctor::gather(
            &pooch_core::doctor::DoctorOptions {
                data: data.path().to_path_buf(),
                source: pooch_store::paths::DataDirSource::Flag,
                check_server: true,
                port_mapping: false,
                tunnel: false,
                fix: false,
                make_invite: false,
            },
        ));
    assert!(facts.ports.is_none() && facts.reach.is_none());
    let found = pooch_doctor::diagnose(&facts);
    let codes: Vec<&str> = found.iter().map(|f| f.code).collect();
    assert_eq!(
        codes.iter().filter(|c| **c == "profile.old").count(),
        1,
        "once for the community: {codes:?}"
    );
    for no in ["store.ok", "server.unreachable", "keys.ok"] {
        assert!(!codes.contains(&no), "{codes:?}");
    }
    assert!(!codes.iter().any(|c| c.starts_with("server.")), "{codes:?}");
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
        assert!(now.contains("\"version\": 5"), "{now}");
        for (version, code, words) in [
            // What builds from before spike 17 wrote.
            ("1", "profile.old_format", "older test version"),
            // Before the server's statements had a place for private mail. It
            // couldn't read its own, and would never have signed again.
            ("2", "profile.old_format", "older test version"),
            ("3", "profile.old_format", "older test version"),
            // And those in which the community's server was an admin. Its
            // server list wouldn't count any more.
            ("4", "profile.old_format", "older test version"),
            ("6", "input.cannot", "newer version"),
        ] {
            let other = now.replace("\"version\": 5", &format!("\"version\": {version}"));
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
        std::fs::write(&file, now.replace("\"version\": 5", "\"version\": 4")).unwrap();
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
