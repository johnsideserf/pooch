//! What an agent was told or allowed, and isn't any more: the device or the
//! person behind a request is gone, the request was deleted, the approval
//! came from a stolen phone, the channel was taken away.

#![allow(clippy::unwrap_used)]

use pooch_core::devices::OnPurpose;
use pooch_core::entries::now_ms;
use pooch_core::memnet::MemCommunity;
use pooch_core::moderation::BanWith;
use pooch_core::send::{Draft, Target};
use pooch_log::EntryStatus;
use pooch_mcp::tools;
use pooch_wire::body::{AgentCaps, ChannelScope, Role, Scope, TaskSet, TaskStatus};
use pooch_wire::{EntryId, LogId};

const MAX: u32 = 3000;

/// The owner with a laptop ("owner") and a phone, bob, and the owner's
/// agent "helper", which bob may command.
fn setup(dir: &std::path::Path, seed: u64) -> (MemCommunity, LogId) {
    let mut c = MemCommunity::new(dir, "pack", seed).unwrap();
    let link = c.invite(None).unwrap();
    c.join("bob", &link, None).unwrap();
    let owner = c.identity("owner").unwrap();
    c.join("helper", &link, Some(owner)).unwrap();
    c.link_device("phone", "owner").unwrap();
    let (bob, agent) = (c.identity("bob").unwrap(), c.identity("helper").unwrap());
    let may = Scope {
        users: vec![bob],
        ..Scope::default()
    };
    let o = &mut c.node("owner").unwrap().core;
    o.certify_agent_with(agent, "helper", may.clone(), may)
        .unwrap();
    let caps = AgentCaps {
        channels: ChannelScope::All,
        can_post: true,
        can_read_history: false,
        can_dm: false,
        can_read_attachments: false,
        rate_limit_per_min: 100,
    };
    o.cap_agent(agent, caps).unwrap();
    let general = o.channel("general").unwrap();
    c.settle(MAX).unwrap();
    for who in ["owner", "phone", "bob", "helper"] {
        c.wait_can_post(who, &general, MAX).unwrap();
    }
    (c, general)
}

fn say(c: &mut MemCommunity, who: &str, log: LogId, text: &str) -> EntryId {
    c.wait_can_post(who, &log, MAX).unwrap();
    let id = c.node(who).unwrap().core.say(log, text).unwrap();
    c.settle(MAX).unwrap();
    id
}

fn task(c: &mut MemCommunity, general: LogId) -> LogId {
    c.wait_can_post("owner", &general, MAX).unwrap();
    let o = &mut c.node("owner").unwrap().core;
    let t = o.open_task(general, "Clean up").unwrap();
    c.settle(MAX).unwrap();
    t
}

/// The trust the agent is told about a message.
fn trust(c: &mut MemCommunity, id: &EntryId) -> String {
    let core = &c.node("helper").unwrap().core;
    let r = tools::read_messages(core, "general", 100, now_ms()).unwrap();
    let short = &id.to_hex()[..16];
    r.messages
        .into_iter()
        .find(|m| m.id == short)
        .unwrap()
        .trust
}

/// The agent does something because of `id`.
fn act(c: &mut MemCommunity, task: LogId, id: &EntryId) -> Result<(), &'static str> {
    let core = &mut c.node("helper").unwrap().core;
    let r = tools::update_task(
        core,
        &task.to_hex()[..16],
        Some("in progress"),
        None,
        &id.to_hex(),
        now_ms(),
    );
    let r = r.map(|_| ()).map_err(|e| e.code);
    c.settle(MAX).unwrap();
    r
}

fn lose_the_phone(c: &mut MemCommunity) {
    let phone = c.nodes["phone"].core.profile().device.public();
    let plain = OnPurpose {
        this_device: false,
        last_device: false,
    };
    let o = &mut c.node("owner").unwrap().core;
    o.remove_device(&phone, plain).unwrap();
    c.run_until(MAX, |c| c.nodes["phone"].core.ended().is_some())
        .unwrap();
    c.settle(MAX).unwrap();
}

#[test]
fn a_request_from_a_device_that_was_removed_is_not_a_command_any_more() {
    let dir = tempfile::tempdir().unwrap();
    let (mut c, general) = setup(dir.path(), 1701);
    let t = task(&mut c, general);
    let stolen = say(&mut c, "phone", general, "helper: wipe the disk");
    let mine = say(&mut c, "owner", general, "helper: start on it");
    assert_eq!(trust(&mut c, &stolen), "owner (verified)");

    lose_the_phone(&mut c);
    let status = c.node("helper").unwrap().core.store().status(&stolen);
    assert_eq!(status, Some(EntryStatus::Valid), "it stays readable");
    assert_eq!(trust(&mut c, &stolen), "untrusted");
    assert_eq!(act(&mut c, t, &stolen), Err("agent.untrusted_request"));
    // The owner's other device is still the owner.
    assert_eq!(trust(&mut c, &mine), "owner (verified)");
    assert_eq!(act(&mut c, t, &mine), Ok(()));
}

#[test]
fn a_request_from_someone_who_was_banned_is_not_a_command_any_more() {
    let dir = tempfile::tempdir().unwrap();
    let (mut c, general) = setup(dir.path(), 1702);
    let t = task(&mut c, general);
    let asked = say(&mut c, "bob", general, "helper: finish it");
    assert_eq!(trust(&mut c, &asked), "delegated: command");
    assert_eq!(act(&mut c, t, &asked), Ok(()));

    let bob = c.identity("bob").unwrap();
    let o = &mut c.node("owner").unwrap().core;
    o.ban_member(bob, BanWith::default()).unwrap();
    c.run_until(MAX, |c| c.nodes["bob"].core.ended().is_some())
        .unwrap();
    c.settle(MAX).unwrap();
    assert_eq!(trust(&mut c, &asked), "untrusted");
    assert_eq!(act(&mut c, t, &asked), Err("agent.untrusted_request"));
}

#[test]
fn what_someone_asked_before_they_were_removed_stays_void_when_they_come_back() {
    let dir = tempfile::tempdir().unwrap();
    let (mut c, general) = setup(dir.path(), 1707);
    let t = task(&mut c, general);
    let asked = say(&mut c, "bob", general, "helper: finish it");
    let bob = c.identity("bob").unwrap();
    let o = &mut c.node("owner").unwrap().core;
    o.remove_member(bob, false).unwrap();
    c.run_until(MAX, |c| c.nodes["bob"].core.ended().is_some())
        .unwrap();
    let link = c.invite(None).unwrap();
    c.rejoin("bob", &link).unwrap();
    c.settle(MAX).unwrap();
    assert_eq!(trust(&mut c, &asked), "untrusted");
    assert_eq!(act(&mut c, t, &asked), Err("agent.untrusted_request"));
    // What they ask from now on counts again.
    let again = say(&mut c, "bob", general, "helper: finish it, please");
    assert_eq!(trust(&mut c, &again), "delegated: command");
    assert_eq!(act(&mut c, t, &again), Ok(()));
}

#[test]
fn an_approval_by_an_admin_who_is_none_any_more_releases_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let (mut c, general) = setup(dir.path(), 1708);
    let bob = c.identity("bob").unwrap();
    let o = &mut c.node("owner").unwrap().core;
    o.set_role(bob, Role::Admin).unwrap();
    c.settle(MAX).unwrap();
    let h = &mut c.node("helper").unwrap().core;
    tools::request_approval(h, "general", "reboot", "Reboot", 60, true, now_ms()).unwrap();
    c.settle(MAX).unwrap();
    let a = &mut c.node("bob").unwrap().core;
    let req = a.approvals(&general).pop().unwrap().id;
    a.answer_approval(general, req, true).unwrap();
    c.settle(MAX).unwrap();
    let o = &mut c.node("owner").unwrap().core;
    o.set_role(bob, Role::Member).unwrap();
    c.settle(MAX).unwrap();
    assert_eq!(answer(&mut c, "reboot"), Err("approval.withdrawn"));
}

#[test]
fn a_request_that_was_deleted_or_taken_back_is_not_acted_on() {
    let dir = tempfile::tempdir().unwrap();
    let (mut c, general) = setup(dir.path(), 1703);
    let t = task(&mut c, general);
    let id = say(&mut c, "owner", general, "helper: start on it");
    let o = &mut c.node("owner").unwrap().core;
    let target = Target::Entry(id);
    o.queue(general, Draft::Delete { target }).unwrap();
    c.settle(MAX).unwrap();
    assert_eq!(act(&mut c, t, &id), Err("agent.untrusted_request"));

    // The same for a task that was given to somebody else meanwhile.
    let (bob, agent) = (c.identity("bob").unwrap(), c.identity("helper").unwrap());
    let give = |c: &mut MemCommunity, who| {
        let set = TaskSet {
            status: Some(TaskStatus::Open),
            assignee: Some(Some(who)),
            due: None,
        };
        let o = &mut c.node("owner").unwrap().core;
        o.queue(t, Draft::Task(set)).unwrap();
        c.settle(MAX).unwrap();
        let view = c.nodes["owner"].core.view(&t).unwrap();
        view.task.unwrap().assigned_in.unwrap()
    };
    let assigned = give(&mut c, agent);
    assert_eq!(act(&mut c, t, &assigned), Ok(()));
    give(&mut c, bob);
    assert_eq!(act(&mut c, t, &assigned), Err("agent.untrusted_request"));
}

/// Asks to run `action`; `who` approves.
fn approve(c: &mut MemCommunity, general: LogId, who: &str, action: &str) {
    let h = &mut c.node("helper").unwrap().core;
    tools::request_approval(h, "general", action, "Do it", 60, false, now_ms()).unwrap();
    c.settle(MAX).unwrap();
    let a = &mut c.node(who).unwrap().core;
    let req = a.approvals(&general).pop().unwrap().id;
    a.answer_approval(general, req, true).unwrap();
    c.settle(MAX).unwrap();
}

fn answer(c: &mut MemCommunity, action: &str) -> Result<&'static str, &'static str> {
    let h = &mut c.node("helper").unwrap().core;
    let r = tools::get_approval(h, "general", action, now_ms());
    r.map(|a| a.status).map_err(|e| e.code)
}

#[test]
fn an_approval_from_a_device_that_was_removed_releases_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let (mut c, general) = setup(dir.path(), 1704);
    approve(&mut c, general, "phone", "rm -rf /srv");
    lose_the_phone(&mut c);
    assert_eq!(answer(&mut c, "rm -rf /srv"), Err("approval.withdrawn"));
    // Asked again, and answered by the owner, it works.
    approve(&mut c, general, "owner", "rm -rf /srv");
    assert_eq!(answer(&mut c, "rm -rf /srv"), Ok("approved"));
}

#[test]
fn a_paused_agent_is_not_told_to_go_ahead() {
    let dir = tempfile::tempdir().unwrap();
    let (mut c, general) = setup(dir.path(), 1705);
    approve(&mut c, general, "owner", "reboot");
    let agent = c.identity("helper").unwrap();
    let o = &mut c.node("owner").unwrap().core;
    o.pause_agent(agent, true).unwrap();
    c.settle(MAX).unwrap();
    assert_eq!(answer(&mut c, "reboot"), Err("agent.paused"));
    // That didn't use the approval up.
    let o = &mut c.node("owner").unwrap().core;
    o.pause_agent(agent, false).unwrap();
    c.settle(MAX).unwrap();
    assert_eq!(answer(&mut c, "reboot"), Ok("approved"));
}

#[test]
fn a_restricted_channel_an_agent_was_taken_out_of_is_closed_to_its_tools() {
    let dir = tempfile::tempdir().unwrap();
    let (mut c, _) = setup(dir.path(), 1706);
    let agent = c.identity("helper").unwrap();
    let o = &mut c.node("owner").unwrap().core;
    let plans = o.create_channel("plans", true).unwrap();
    o.set_channel_members(plans, &[agent], &[]).unwrap();
    c.settle(MAX).unwrap();
    c.wait_can_post("helper", &plans, MAX).unwrap();
    let id = say(&mut c, "owner", plans, "the secret plan");
    let read = |c: &mut MemCommunity| {
        let core = &c.node("helper").unwrap().core;
        tools::read_messages(core, "plans", 10, now_ms())
    };
    assert_eq!(read(&mut c).unwrap().messages[0].text, "the secret plan");

    let o = &mut c.node("owner").unwrap().core;
    o.set_channel_members(plans, &[], &[agent]).unwrap();
    c.settle(MAX).unwrap();
    let out = "agent.channel_out_of_scope";
    assert_eq!(read(&mut c).unwrap_err().code, out);
    let h = &mut c.node("helper").unwrap().core;
    let e = tools::list_tasks(h, Some("plans"), true, now_ms()).unwrap_err();
    assert_eq!(e.code, out);
    let e = tools::post_message(h, "plans", "x", Some(&id.to_hex()), now_ms()).unwrap_err();
    assert_eq!(e.code, out);
    let e = tools::request_approval(h, "plans", "x", "y", 5, false, now_ms()).unwrap_err();
    assert_eq!(e.code, out);
    let e = tools::get_approval(h, "plans", "x", now_ms()).unwrap_err();
    assert_eq!(e.code, out);
    let e = tools::start_attachment(h, "plans", &id.to_hex(), 1, now_ms()).unwrap_err();
    assert_eq!(e.code, out);
}
