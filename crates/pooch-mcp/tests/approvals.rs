//! Spike 7 MCP tools on the in-memory network, the agent acting through
//! the same tool functions the MCP server calls: `request_approval` and
//! `get_approval` round trips (approve once, deny, expire), and posts
//! refused in plain words while the agent is paused or muted.

#![allow(clippy::unwrap_used)]

use pooch_core::entries::now_ms;
use pooch_core::memnet::MemCommunity;
use pooch_mcp::tools;

const MAX: u32 = 3000;

fn setup(dir: &std::path::Path) -> MemCommunity {
    let mut c = MemCommunity::new(dir, "pack", 41).unwrap();
    let link = c.invite(None).unwrap();
    c.join("bob", &link, None).unwrap();
    let owner = c.identity("owner").unwrap();
    c.join("helper", &link, Some(owner)).unwrap();
    let agent = c.identity("helper").unwrap();
    let o = &mut c.node("owner").unwrap().core;
    o.certify_agent(agent, "helper").unwrap();
    let general = o.channel("general").unwrap();
    c.settle(MAX).unwrap();
    for who in ["owner", "bob", "helper"] {
        c.wait_can_post(who, &general, MAX).unwrap();
    }
    c
}

fn status(c: &mut MemCommunity, action: &str) -> &'static str {
    let h = &mut c.node("helper").unwrap().core;
    tools::get_approval(h, "general", action, now_ms())
        .unwrap()
        .status
}

/// The request id (as the owner sees it) for `action`.
fn request_of(c: &mut MemCommunity, action: &str) -> pooch_wire::EntryId {
    let o = &mut c.node("owner").unwrap().core;
    let general = o.channel("general").unwrap();
    let hash = pooch_core::approvals::action_hash(action);
    o.approvals(&general)
        .into_iter()
        .rev()
        .find(|a| a.action_hash == hash)
        .unwrap()
        .id
}

#[test]
fn an_approval_releases_the_exact_action_once() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = setup(dir.path());
    let action = "git push origin main";

    let h = &mut c.node("helper").unwrap().core;
    let e = tools::get_approval(h, "general", action, now_ms()).unwrap_err();
    assert_eq!(e.code, "approval.not_found", "{}", e.message);
    for (act, minutes, code) in [
        ("  ", 10, "approval.no_action"),
        (action, 0, "approval.bad_expiry"),
        (action, 100_000, "approval.bad_expiry"),
    ] {
        let e = tools::request_approval(h, "general", act, "Push", minutes, false, now_ms())
            .unwrap_err();
        assert_eq!(e.code, code, "{}", e.message);
    }
    let (_, asked) =
        tools::request_approval(h, "general", action, "Push main", 10, false, now_ms()).unwrap();
    assert_eq!(
        asked.action_hash,
        pooch_core::approvals::action_hash(action).to_hex()
    );
    assert_eq!(asked.approvers.len(), 1, "{:?}", asked.approvers);
    c.settle(MAX).unwrap();
    assert_eq!(status(&mut c, action), "pending");

    // Bob may not answer; the owner may.
    let req = request_of(&mut c, action);
    let general = c.node("bob").unwrap().core.channel("general").unwrap();
    let e = c
        .node("bob")
        .unwrap()
        .core
        .answer_approval(general, req, true)
        .unwrap_err();
    assert_eq!(e.code(), "auth.not_allowed", "{e}");
    c.node("owner")
        .unwrap()
        .core
        .answer_approval(general, req, true)
        .unwrap();
    c.settle(MAX).unwrap();
    let h = &mut c.node("helper").unwrap().core;
    let first = tools::get_approval(h, "general", action, now_ms()).unwrap();
    assert_eq!(first.status, "approved");
    assert!(first.by.unwrap().starts_with("owner-"));
    // Another action isn't covered; the same one isn't released twice.
    let e = tools::get_approval(h, "general", "git push --force", now_ms()).unwrap_err();
    assert_eq!(e.code, "approval.not_found");
    assert_eq!(status(&mut c, action), "used");

    // Denied.
    let h = &mut c.node("helper").unwrap().core;
    tools::request_approval(h, "general", "rm -rf /srv", "Wipe", 10, true, now_ms()).unwrap();
    c.settle(MAX).unwrap();
    let req = request_of(&mut c, "rm -rf /srv");
    c.node("owner")
        .unwrap()
        .core
        .answer_approval(general, req, false)
        .unwrap();
    c.settle(MAX).unwrap();
    assert_eq!(status(&mut c, "rm -rf /srv"), "denied");

    // Nobody answered in time (checked with a clock past the deadline).
    let h = &mut c.node("helper").unwrap().core;
    tools::request_approval(h, "general", "reboot", "Reboot", 1, false, now_ms()).unwrap();
    c.settle(MAX).unwrap();
    let h = &mut c.node("helper").unwrap().core;
    let late = tools::get_approval(h, "general", "reboot", now_ms() + 120_000).unwrap();
    assert_eq!(late.status, "expired");
}

#[test]
fn a_paused_or_muted_agent_is_refused_in_plain_words() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = setup(dir.path());
    let agent = c.identity("helper").unwrap();
    let general = c.node("owner").unwrap().core.channel("general").unwrap();

    c.node("owner")
        .unwrap()
        .core
        .pause_agent(agent, true)
        .unwrap();
    c.settle(MAX).unwrap();
    let h = &mut c.node("helper").unwrap().core;
    let before = h.store().len();
    let e = tools::post_message(h, "general", "hi", None, now_ms()).unwrap_err();
    assert_eq!(e.code, "agent.paused");
    assert!(e.message.contains("owner has paused it"), "{}", e.message);
    let e = tools::request_approval(h, "general", "x", "y", 5, false, now_ms()).unwrap_err();
    assert_eq!(e.code, "agent.paused");
    // Reading still works.
    tools::read_messages(h, "general", 10, now_ms()).unwrap();
    assert_eq!(h.store().len(), before, "nothing signed");
    assert_eq!(h.outbox().items().count(), 0, "nothing queued");

    c.node("owner")
        .unwrap()
        .core
        .pause_agent(agent, false)
        .unwrap();
    c.node("owner")
        .unwrap()
        .core
        .mute_agent(agent, true)
        .unwrap();
    c.settle(MAX).unwrap();
    let h = &mut c.node("helper").unwrap().core;
    let e = tools::post_message(h, "general", "hi", None, now_ms()).unwrap_err();
    assert_eq!(e.code, "agent.muted");
    assert!(e.message.contains("admin has muted"), "{}", e.message);

    c.node("owner")
        .unwrap()
        .core
        .mute_agent(agent, false)
        .unwrap();
    c.settle(MAX).unwrap();
    c.wait_can_post("helper", &general, MAX).unwrap();
    let h = &mut c.node("helper").unwrap().core;
    tools::post_message(h, "general", "back", None, now_ms()).unwrap();
}
