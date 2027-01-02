//! Files that are damaged, can't be read or can't be written for a while:
//! what goes on then, and what is said.

use super::desk::Desk;
use super::findings::{a_desk, were, who};
use super::screens::{disk, view};
use super::*;
use crate::error::CoreError;

/// A copy from this morning looks whole and isn't: what came since is gone
/// without a word. So nobody is told to put one back.
#[test]
fn nobody_is_told_to_put_a_copy_back() {
    let e = CoreError::Private(PrivateTrouble::Damaged);
    assert!(e.action().starts_with("Start anew."), "{}", e.action());
    assert!(!e.action().contains("copy") && !e.action().contains("back"));
}
/// Alice's message is signed and hasn't gone out. Where it still has to go
/// is damaged, and the message isn't. It doesn't pass for sent, and she can
/// send it again.
#[test]
fn a_message_that_still_waited_doesnt_pass_for_sent() {
    let (_d, mut c) = pack(801);
    say(&mut c, "alice", "bob", "before");
    steps(&mut c, 100);
    let bob = c.identity("bob").unwrap();
    let core = &mut c.node("alice").unwrap().core;
    core.groups.kill_at(Some(crate::group::Kill::BeforeDrop));
    assert!(core.private_say(&bob, "it waits").is_err());
    let dir = c.nodes["alice"].dir.clone();
    c.go_offline("alice").unwrap();
    let mut v = vault::Vault::open(&dir).unwrap();
    let posts: Vec<Vec<u8>> = v.scan(b"p/").map(|(k, _)| k.to_vec()).collect();
    assert_eq!(posts.len(), 2);
    let gone = posts.into_iter().map(vault::Op::Delete);
    v.commit(gone.collect(), true).unwrap();
    drop(v);
    let path = dir.join(vault::FILE);
    let mut bytes = std::fs::read(&path).unwrap();
    bytes[..8].copy_from_slice(b"whatever");
    std::fs::write(&path, bytes).unwrap();
    c.come_back("alice").unwrap();
    let core = &mut c.node("alice").unwrap().core;
    core.private_start_anew().unwrap();
    steps(&mut c, 100);
    let v = view(&c, "alice", "bob");
    assert_eq!(texts(&c, "alice", "bob"), ["before", "it waits"]);
    for m in &v.messages {
        let not =
            matches!(&m.state, Some(bag::PrivateState::NotSent(why)) if why.contains("can't tell"));
        assert!(not, "{:?}", m.state);
    }
    assert_eq!(c.nodes["alice"].core.private_unreadable().unopened, 0);
    assert_eq!(texts(&c, "bob", "alice"), ["before"]);
    // Both again: who has one doesn't get it twice.
    for m in &v.messages {
        let core = &mut c.node("alice").unwrap().core;
        core.private_retry_letter(&m.id).unwrap();
    }
    steps(&mut c, 300);
    assert_eq!(texts(&c, "bob", "alice"), ["before", "it waits"]);
    let v = view(&c, "alice", "bob");
    let sent = |m: &bag::PrivateMessage| m.state == Some(bag::PrivateState::Sent);
    assert!(v.messages.iter().all(sent));
}
/// A bad sector: the file is there and can't be read. That isn't a disk that
/// works again in a moment. After a minute it says so, and there is a way
/// out.
#[test]
fn a_file_that_cant_be_read_counts_as_damaged_after_a_minute() {
    for name in [vault::FILE, vault::KEYS] {
        let (_d, mut c) = pack(802);
        say(&mut c, "alice", "bob", "one");
        steps(&mut c, 100);
        c.go_offline("bob2").unwrap();
        c.go_offline("bob").unwrap();
        vault::broken::UNREADABLE.set(Some((name, 0..8)));
        // (Only Bob opens his files meanwhile.)
        c.come_back("bob").unwrap();
        let trouble = |c: &MemCommunity| c.nodes["bob"].core.private_trouble();
        for _ in 0..600 {
            let _ = c.step();
        }
        assert_eq!(trouble(&c), Some(PrivateTrouble::Disk), "half a minute");
        say(&mut c, "alice", "bob", "two");
        for _ in 0..1400 {
            let _ = c.step();
        }
        assert_eq!(trouble(&c), Some(PrivateTrouble::Damaged), "{name}");
        let core = &mut c.node("bob").unwrap().core;
        core.private_start_anew().unwrap();
        vault::broken::UNREADABLE.set(None);
        steps(&mut c, 300);
        assert_eq!(trouble(&c), None);
        let there = texts(&c, "bob", "alice");
        assert!(there.contains(&"two".into()), "{there:?}");
        let said = c.nodes["bob"].core.private_unreadable().unopened;
        assert!(there.contains(&"one".into()) || said > 0, "{there:?}");
    }
}
/// The disk fails for minutes. Nothing piles up, the files aren't read over
/// and over, chat doesn't wait, and no step fails because of it. Then all is
/// there.
#[test]
fn a_disk_that_fails_for_long_costs_little() {
    for opens in [false, true] {
        let (_d, mut c) = pack(803);
        c.go_offline("bob2").unwrap();
        disk(&mut c, "bob", false);
        c.node("bob").unwrap().core.private.cant_open(!opens);
        for n in 0..5 {
            say(&mut c, "alice", "bob", &format!("{n}"));
        }
        let before = vault::broken::OPENED.get();
        steps(&mut c, 1000);
        let core = &mut c.node("bob").unwrap().core;
        assert_eq!(core.private_trouble(), Some(PrivateTrouble::Disk));
        let general = core.channel("general").unwrap();
        core.queue(general, draft("still here")).unwrap();
        steps(&mut c, 1000);
        let opened = vault::broken::OPENED.get() - before;
        assert!(opened <= 14, "{opens}: read {opened} times");
        assert_eq!(c.nodes["bob"].core.private_unread(), 0, "{opens}");
        let heard = c.nodes["alice"].core.view(&general).unwrap();
        assert!(heard.messages.iter().any(|m| m.text == "still here"));
        disk(&mut c, "bob", true);
        c.node("bob").unwrap().core.private.cant_open(false);
        steps(&mut c, 800);
        assert_eq!(c.nodes["bob"].core.private_trouble(), None);
        assert_eq!(texts(&c, "bob", "alice").len(), 5, "{opens}");
    }
}
/// You were told of more losses than there are now. What is lost today is
/// said all the same.
#[test]
fn a_new_loss_isnt_hidden_by_an_old_one() {
    let d = tempfile::tempdir().unwrap();
    let list = |all: &[u64]| {
        let mut e = pooch_wire::codec::Enc::new();
        e.array(all.len() as u64);
        all.iter().for_each(|n| drop(e.u64(*n)));
        e.into_bytes()
    };
    let all = vec![
        (b"u".to_vec(), list(&[2, 0, 0])),
        (b"s".to_vec(), list(&[0, 10, 0, 0])),
    ];
    let ops = Private::choose(all, 3, &PublicKey([1; 32]));
    let mut v = vault::Vault::open(d.path()).unwrap();
    v.commit(ops, false).unwrap();
    drop(v);
    let p = Private::open(d.path(), Hash([1; 32]));
    assert_eq!(p.news(1), 3);
}
