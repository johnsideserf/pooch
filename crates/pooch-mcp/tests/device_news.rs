//! Spike 16: an agent never learns that a device was added to its owner's
//! account or removed from it, nor is it told about its own devices.

#![allow(clippy::unwrap_used)]

use pooch_core::device_news::FILE;
use pooch_core::devices::OnPurpose;
use pooch_core::memnet::MemCommunity;
use pooch_crypto::SigningKey;
use pooch_mcp::tools;
use pooch_wire::body::{AgentCaps, ChannelScope};

const MAX: u32 = 4000;

/// The answers of the tools that say the most, and of a refusal.
fn all_an_agent_reads(c: &mut MemCommunity, now: u64) -> String {
    let core = &mut c.node("helper").unwrap().core;
    let messages = tools::read_messages(core, "general", 50, now).unwrap();
    let tasks = tools::list_tasks(core, None, true, now).unwrap();
    let refused = tools::update_task(core, "Bake", None, Some("Bob"), "00", now);
    [
        serde_json::to_string(&messages).unwrap(),
        serde_json::to_string(&tasks).unwrap(),
        format!("{:?}", refused.unwrap_err()),
    ]
    .join("\n")
}

#[test]
fn agents_never_learn_that_devices_were_added_or_removed() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = MemCommunity::new(dir.path(), "pack", 1620).unwrap();
    let link = c.invite(None).unwrap();
    c.link_device("phone", "owner").unwrap();
    c.settle(MAX).unwrap();
    let ben = c.identity("owner").unwrap();
    c.join("helper", &link, Some(ben)).unwrap();
    let agent = c.identity("helper").unwrap();
    c.settle(MAX).unwrap();
    let general = c.nodes["owner"].core.channel("general").unwrap();
    let caps = AgentCaps {
        channels: ChannelScope::All,
        can_post: true,
        can_read_history: true,
        can_dm: true,
        can_read_attachments: false,
        rate_limit_per_min: 100,
    };
    let core = &mut c.node("owner").unwrap().core;
    core.certify_agent(agent, "helper").unwrap();
    core.cap_agent(agent, caps).unwrap();
    c.settle(MAX).unwrap();
    c.wait_can_post("owner", &general, MAX).unwrap();
    c.wait_can_post("helper", &general, MAX).unwrap();
    let core = &mut c.node("owner").unwrap().core;
    core.say(general, "hello").unwrap();
    core.open_task(general, "Bake").unwrap();
    c.settle(MAX).unwrap();

    let now = pooch_core::entries::now_ms();
    let before = all_an_agent_reads(&mut c, now);
    assert!(before.contains("hello") && before.contains("Bake"));

    let key = |n: u8| SigningKey::from_seed([n; 32]).public();
    let phone = &mut c.node("phone").unwrap().core;
    phone.add_device(key(50)).unwrap();
    phone.add_device(key(51)).unwrap();
    c.settle(MAX).unwrap();
    let phone = &mut c.node("phone").unwrap().core;
    phone.remove_device(&key(51), OnPurpose::default()).unwrap();
    // And one of the agent's own.
    c.node("helper").unwrap().core.add_device(key(52)).unwrap();
    c.settle(MAX).unwrap();
    let told = c.nodes["owner"].core.device_news();
    assert_eq!(told.len(), 2, "its owner is told");
    assert_eq!(all_an_agent_reads(&mut c, now), before);

    // It isn't in the agent's own folder either. Even if somebody copied
    // it there, no tool would say it.
    let mine = c.nodes["owner"].dir.join(FILE);
    let its = c.nodes["helper"].dir.join(FILE);
    assert!(mine.exists() && !its.exists());
    std::fs::copy(&mine, &its).unwrap();
    c.restart("helper").unwrap();
    c.settle(MAX).unwrap();
    c.wait_can_post("helper", &general, MAX).unwrap();
    assert_eq!(all_an_agent_reads(&mut c, now), before);
}
