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
