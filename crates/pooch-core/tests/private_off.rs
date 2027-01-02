//! As long as no app shows private messages, nothing of them happens: no
//! frame, no file, and a modified app can't make a server keep any.

#![allow(clippy::unwrap_used)]

use std::path::Path;

use pooch_core::mail::{CH_MAIL, MailMsg};
use pooch_core::memnet::MemCommunity;
use pooch_transport::Transport;

fn files(dir: &Path) -> Vec<String> {
    let all = std::fs::read_dir(dir).unwrap();
    let all = all.map(|e| e.unwrap().file_name().into_string().unwrap());
    // (The app's are in a folder that is called `private`.)
    let ours = all.filter(|n| n.starts_with("private") || n.starts_with("mailbox."));
    ours.collect()
}

#[test]
fn without_screens_nothing_happens() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = MemCommunity::new(dir.path(), "pack", 1).unwrap();
    c.net.record();
    let link = c.invite(None).unwrap();
    for who in ["alice", "bob", "carl"] {
        c.join(who, &link, None).unwrap();
    }
    c.link_device("carl2", "carl").unwrap();
    c.settle(20_000).unwrap();
    let bob = c.identity("bob").unwrap();
    let alice = &mut c.node("alice").unwrap().core;
    let e = alice.private_say(&bob, "hi").unwrap_err();
    assert!(e.to_string().contains("don't work yet"), "{e}");
    assert!(alice.private_talks().is_empty());
    // What a modified app sends is ignored.
    let (peer, server) = {
        let n = &c.nodes["carl"];
        (n.net.local_peer(), n.core.server_peer())
    };
    let to = c.nodes["bob"].core.device();
    let envelope = vec![7; 2048];
    for m in [MailMsg::Collect, MailMsg::Drop { to, envelope }] {
        c.net.inject_raw(peer, server, m.to_frame()).unwrap();
    }
    // And an app keeps nothing of what a modified server sends.
    let alice = c.nodes["alice"].net.local_peer();
    for run in 0..1000u64 {
        let mut bytes = [0; 16];
        bytes[..8].copy_from_slice(&run.to_le_bytes());
        let m = MailMsg::Hello { run: bytes };
        c.net.inject_raw(server, alice, m.to_frame()).unwrap();
    }
    for _ in 0..200 {
        c.step().unwrap();
    }
    assert_eq!(c.nodes["alice"].core.private_unread(), 0);
    let carl2 = c.nodes["carl2"].core.device();
    let carl = &mut c.node("carl").unwrap().core;
    carl.remove_device(&carl2, Default::default()).unwrap();
    for who in ["alice", "bob"] {
        c.restart(who).unwrap();
    }
    c.restart_host().unwrap();
    c.settle(20_000).unwrap();
    let mail = c.net.record().into_iter();
    let mail = mail.filter(|r| r.bytes[0] == CH_MAIL && r.from != peer);
    assert_eq!(mail.count(), 1000, "only what was put in above");
    assert!(files(&c.host_dir).is_empty());
    for n in c.nodes.values() {
        assert!(files(&n.dir).is_empty());
    }
}
