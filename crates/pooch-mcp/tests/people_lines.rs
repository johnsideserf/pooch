//! The app's quiet lines about people (joined, banned, …) are
//! not messages, and an agent never reads one.

#![allow(clippy::unwrap_used)]

use pooch_core::entries::now_ms;
use pooch_core::memnet::MemCommunity;
use pooch_core::moderation::BanWith;
use pooch_mcp::tools;

const MAX: u32 = 3000;

#[test]
fn an_agent_reads_no_lines_about_people() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = MemCommunity::new(dir.path(), "pack", 77).unwrap();
    let link = c.invite(None).unwrap();
    c.join("bob", &link, None).unwrap();
    let owner = c.identity("owner").unwrap();
    c.join("helper", &link, Some(owner)).unwrap();
    let agent = c.identity("helper").unwrap();
    let general = c.node("owner").unwrap().core.channel("general").unwrap();
    let o = &mut c.node("owner").unwrap().core;
    o.certify_agent(agent, "helper").unwrap();
    c.settle(MAX).unwrap();
    let bob = c.identity("bob").unwrap();
    let o = &mut c.node("owner").unwrap().core;
    o.ban_member(bob, BanWith::default()).unwrap();
    c.settle(MAX).unwrap();
    c.wait_can_post("helper", &general, MAX).unwrap();

    let core = &c.node("helper").unwrap().core;
    let events = core.store().membership().people_events();
    assert!(events.iter().any(|e| e.who == bob), "its device knows");
    let read = tools::read_messages(core, "general", 50, now_ms()).unwrap();
    // It joined after the welcome and may not read history: nothing else
    // is there to read.
    let texts: Vec<_> = read.messages.iter().map(|m| m.text.as_str()).collect();
    assert!(texts.iter().all(|t| *t == "Welcome to pack!"), "{texts:?}");
    let all = serde_json::to_string(&read).unwrap().to_lowercase();
    for word in ["banned", "joined", "unread"] {
        assert!(!all.contains(word), "{word}: {all}");
    }
}
