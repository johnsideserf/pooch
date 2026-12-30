//! Spike 14: agents never learn whom their owner compared numbers with.

#![allow(clippy::unwrap_used)]

use pooch_core::memnet::MemCommunity;
use pooch_core::send::Draft;
use pooch_mcp::tools;
use pooch_wire::body::{AgentCaps, ChannelScope, TaskSet};
use pooch_wire::{EntryId, LogId};

const MAX: u32 = 4000;

/// Everything an agent can read about people, as the text it gets. `asked`
/// is its owner's request to give the task to "Bob".
fn all_an_agent_reads(c: &mut MemCommunity, general: LogId, asked: EntryId, now: u64) -> String {
    c.wait_can_post("helper", &general, MAX).unwrap();
    let core = &mut c.node("helper").unwrap().core;
    let messages = tools::read_messages(core, "general", 50, now).unwrap();
    let tasks = tools::list_tasks(core, None, true, now).unwrap();
    // What a refusal about somebody says.
    let refused = tools::update_task(core, "Bake", None, Some("Bob"), &asked.to_hex(), now);
    [
        serde_json::to_string(&messages).unwrap(),
        serde_json::to_string(&tasks).unwrap(),
        format!("{:?}", refused.unwrap_err()),
    ]
    .join("\n")
}

#[test]
fn agents_never_learn_whom_their_owner_checked() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = MemCommunity::new(dir.path(), "pack", 1420).unwrap();
    let link = c.invite(None).unwrap();
    for who in ["bob", "eve"] {
        c.join(who, &link, None).unwrap();
        c.settle(MAX).unwrap();
    }
    let owner = c.identity("owner").unwrap();
    c.join("helper", &link, Some(owner)).unwrap();
    let agent = c.identity("helper").unwrap();
    c.settle(MAX).unwrap();
    let general = c.nodes["owner"].core.channel("general").unwrap();
    let o = &mut c.node("owner").unwrap().core;
    o.certify_agent(agent, "helper").unwrap();
    let caps = AgentCaps {
        channels: ChannelScope::All,
        can_post: true,
        can_read_history: true,
        can_dm: true,
        can_read_attachments: false,
        rate_limit_per_min: 100,
    };
    o.cap_agent(agent, caps).unwrap();
    // Two people with one name, so that IDs are told apart too.
    for (who, name) in [("bob", "Bob"), ("eve", "B\u{43E}b")] {
        c.node(who).unwrap().core.set_profile(name, None).unwrap();
        c.settle(MAX).unwrap();
        c.wait_can_post(who, &general, MAX).unwrap();
        c.node(who).unwrap().core.say(general, "hello").unwrap();
        c.settle(MAX).unwrap();
    }
    let bob = c.identity("bob").unwrap();
    let eve = c.identity("eve").unwrap();
    c.wait_can_post("owner", &general, MAX).unwrap();
    let o = &mut c.node("owner").unwrap().core;
    let asked = o.say(general, "@helper give it to Bob").unwrap();
    let task = o.open_task(general, "Bake").unwrap();
    c.settle(MAX).unwrap();
    let to_helper = TaskSet {
        assignee: Some(Some(agent)),
        ..TaskSet::default()
    };
    let o = &mut c.node("owner").unwrap().core;
    o.queue(task, Draft::Task(to_helper)).unwrap();
    c.settle(MAX).unwrap();

    let now = pooch_core::entries::now_ms();
    let before = all_an_agent_reads(&mut c, general, asked, now);
    // It does get what tells the two apart.
    let ids = [bob, eve].map(|id| format!("(member-{})", &id.to_hex()[..16]));
    for id in &ids {
        assert!(before.contains(id), "{id} in {before}");
    }
    assert!(before.contains("Bake"), "{before}");

    let o = &mut c.node("owner").unwrap().core;
    o.set_check(bob, Some(true)).unwrap();
    o.set_check(eve, Some(false)).unwrap();
    c.settle(MAX).unwrap();
    assert_eq!(all_an_agent_reads(&mut c, general, asked, now), before);
    // It isn't in the agent's own folder either.
    let mine = c.nodes["owner"].dir.join("checked.json");
    let its = c.nodes["helper"].dir.join("checked.json");
    assert!(mine.exists() && !its.exists());

    // Even if somebody copied it there, no tool would say it.
    std::fs::copy(&mine, &its).unwrap();
    c.restart("helper").unwrap();
    c.settle(MAX).unwrap();
    assert!(c.nodes["helper"].core.checks().matched(&bob), "it is read");
    assert_eq!(all_an_agent_reads(&mut c, general, asked, now), before);
}
