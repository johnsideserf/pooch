//! Spike 12: an agent's tasks. Assigning one to an agent is a request like
//! any other: whether the agent may act on it is decided by who assigned
//! it, not by its being assigned.

#![allow(clippy::unwrap_used)]

use pooch_core::due::Day;
use pooch_core::entries::now_ms;
use pooch_core::memnet::MemCommunity;
use pooch_core::moderation::BanWith;
use pooch_core::send::Draft;
use pooch_log::EntryStatus;
use pooch_mcp::tools::{self, TaggedTask};
use pooch_wire::body::{AgentCaps, ChannelScope, Scope, TaskSet, TaskStatus};
use pooch_wire::{EntryId, LogId};

const MAX: u32 = 3000;

/// owner, bob, and the owner's agent "helper", which may do everything in
/// #general only.
fn setup(dir: &std::path::Path, seed: u64, history: bool) -> (MemCommunity, LogId) {
    let mut c = MemCommunity::new(dir, "pack", seed).unwrap();
    let link = c.invite(None).unwrap();
    c.join("bob", &link, None).unwrap();
    let general = c.node("owner").unwrap().core.channel("general").unwrap();
    c.settle(MAX).unwrap();
    c.wait_can_post("owner", &general, MAX).unwrap();
    c.node("owner")
        .unwrap()
        .core
        .open_task(general, "Old plans")
        .unwrap();
    c.settle(MAX).unwrap();
    let owner = c.identity("owner").unwrap();
    c.join("helper", &link, Some(owner)).unwrap();
    let agent = c.identity("helper").unwrap();
    let o = &mut c.node("owner").unwrap().core;
    o.certify_agent(agent, "helper").unwrap();
    let caps = AgentCaps {
        channels: ChannelScope::Only(vec![general]),
        can_post: true,
        can_read_history: history,
        can_dm: false,
        can_read_attachments: false,
        rate_limit_per_min: 100,
    };
    o.cap_agent(agent, caps).unwrap();
    c.settle(MAX).unwrap();
    for who in ["owner", "bob", "helper"] {
        c.wait_can_post(who, &general, MAX).unwrap();
    }
    (c, general)
}

fn open(c: &mut MemCommunity, who: &str, channel: LogId, title: &str) -> LogId {
    c.wait_can_post(who, &channel, MAX).unwrap();
    let t = c.node(who).unwrap().core.open_task(channel, title).unwrap();
    c.settle(MAX).unwrap();
    t
}

fn change(c: &mut MemCommunity, who: &str, thread: LogId, t: TaskSet) {
    let core = &mut c.node(who).unwrap().core;
    core.queue(thread, Draft::Task(t)).unwrap();
    c.settle(MAX).unwrap();
}

fn to_helper(c: &MemCommunity) -> TaskSet {
    TaskSet {
        assignee: Some(Some(c.identity("helper").unwrap())),
        ..TaskSet::default()
    }
}

fn list(c: &mut MemCommunity, done: bool) -> Vec<TaggedTask> {
    let core = &c.node("helper").unwrap().core;
    tools::list_tasks(core, None, done, now_ms()).unwrap()
}

#[test]
fn assigning_an_agent_does_not_command_it() {
    let dir = tempfile::tempdir().unwrap();
    let (mut c, general) = setup(dir.path(), 1251, false);
    let theirs = open(&mut c, "bob", general, "Wipe the disk");
    let ours = open(&mut c, "owner", general, "Write notes");
    assert!(list(&mut c, true).is_empty(), "nothing is assigned yet");

    let mut t = to_helper(&c);
    t.due = Some(Some(Day::parse("2027-01-05").unwrap().to_wire()));
    change(&mut c, "bob", theirs, t);
    let t = to_helper(&c);
    change(&mut c, "owner", ours, t);
    let all = list(&mut c, false);
    assert_eq!(all.len(), 2);
    let find = |title: &str| {
        let mut of = all.iter();
        let t = of.find(|t| t.title.as_deref() == Some(title));
        t.unwrap().clone()
    };
    let (bobs, owners) = (find("Wipe the disk"), find("Write notes"));
    assert_eq!(bobs.trust, "untrusted");
    assert_eq!(owners.trust, "owner (verified)");
    assert_eq!(bobs.due.as_deref(), Some("2027-01-05"));
    assert_eq!((owners.due, bobs.status), (None, "open"));
    assert_eq!(bobs.channel, "#general");

    // The assignment itself is what the agent acts on, or doesn't.
    let core = &mut c.node("helper").unwrap().core;
    let done = Some("done");
    let e = tools::update_task(core, &bobs.id, done, None, &bobs.assignment, now_ms());
    assert_eq!(e.unwrap_err().code, "agent.untrusted_request");
    tools::update_task(core, &owners.id, done, None, &owners.assignment, now_ms()).unwrap();
    c.settle(MAX).unwrap();
    assert_eq!(list(&mut c, false).len(), 1);
    assert_eq!(list(&mut c, true).len(), 2);

    // The owner takes it over: now it is a command.
    let t = to_helper(&c);
    change(&mut c, "owner", theirs, t);
    let again = list(&mut c, false).remove(0);
    assert_eq!(again.trust, "owner (verified)");
    // Bob changing something else about it doesn't make it his request, nor
    // the owner's status change bob's assignment the owner's.
    let late = TaskSet {
        due: Some(None),
        ..TaskSet::default()
    };
    change(&mut c, "bob", theirs, late);
    assert_eq!(list(&mut c, false).remove(0).trust, "owner (verified)");
    let t = to_helper(&c);
    change(&mut c, "bob", theirs, t);
    let blocked = TaskSet {
        status: Some(TaskStatus::Blocked),
        ..TaskSet::default()
    };
    change(&mut c, "owner", theirs, blocked);
    assert_eq!(list(&mut c, false).remove(0).trust, "untrusted");
}

#[test]
fn an_agent_sees_no_tasks_outside_its_channels() {
    let dir = tempfile::tempdir().unwrap();
    let (mut c, general) = setup(dir.path(), 1252, true);
    let o = &mut c.node("owner").unwrap().core;
    let random = o.create_channel("random", false).unwrap();
    c.settle(MAX).unwrap();
    let elsewhere = open(&mut c, "owner", random, "Same name");
    // A modified app assigns it anyway: the honest one refuses.
    let who = c.identity("helper").unwrap();
    let o = &mut c.node("owner").unwrap().core;
    o.set_task(elsewhere, None, Some(Some(who))).unwrap();
    c.settle(MAX).unwrap();
    assert!(list(&mut c, true).is_empty());
    let core = &c.node("helper").unwrap().core;
    let e = tools::list_tasks(core, Some("random"), true, now_ms()).unwrap_err();
    assert_eq!(e.code, "agent.channel_out_of_scope");

    // A task here with that name isn't mixed up with the one there.
    let here = open(&mut c, "owner", general, "Same name");
    let t = to_helper(&c);
    change(&mut c, "owner", here, t);
    let core = &c.node("helper").unwrap().core;
    let r = tools::read_messages(core, "Same name", 10, now_ms()).unwrap();
    assert_eq!(r.task.unwrap(), "open (assigned to you)");
    assert_eq!(list(&mut c, true).len(), 1);

    // Two here: it has to say which, and is told the IDs.
    let second = open(&mut c, "bob", general, "Same name");
    let core = &c.node("helper").unwrap().core;
    let e = tools::read_messages(core, "Same name", 10, now_ms()).unwrap_err();
    assert_eq!(e.code, "name.ambiguous");
    for (id, listed) in [(here, true), (second, true), (elsewhere, false)] {
        let id = &id.to_hex()[..16];
        assert_eq!(e.message.contains(id), listed, "{}", e.message);
    }
    let id = &here.to_hex()[..16];
    assert!(tools::read_messages(core, id, 10, now_ms()).is_ok());
}

/// What an agent already has on its device stays there when an admin takes
/// a channel away from it. Its tools stop giving it out.
#[test]
fn a_channel_taken_away_from_an_agent_takes_its_tasks_along() {
    let dir = tempfile::tempdir().unwrap();
    let (mut c, general) = setup(dir.path(), 1254, true);
    let helper = c.identity("helper").unwrap();
    let caps = |channels: Vec<LogId>| AgentCaps {
        channels: ChannelScope::Only(channels),
        can_post: true,
        can_read_history: true,
        can_dm: false,
        can_read_attachments: false,
        rate_limit_per_min: 100,
    };
    let o = &mut c.node("owner").unwrap().core;
    let random = o.create_channel("random", false).unwrap();
    o.cap_agent(helper, caps(vec![general, random])).unwrap();
    c.settle(MAX).unwrap();
    c.wait_can_post("helper", &random, MAX).unwrap();
    let there = open(&mut c, "owner", random, "Same name");
    let t = to_helper(&c);
    change(&mut c, "owner", there, t);
    assert_eq!(list(&mut c, true).len(), 1, "it has it, and may");

    let o = &mut c.node("owner").unwrap().core;
    o.cap_agent(helper, caps(vec![general])).unwrap();
    c.settle(MAX).unwrap();
    let core = &c.node("helper").unwrap().core;
    assert_eq!(core.find_threads("Same name").len(), 1, "still on its disk");
    assert!(list(&mut c, true).is_empty());
    let core = &c.node("helper").unwrap().core;
    let e = tools::read_messages(core, "Same name", 10, now_ms()).unwrap_err();
    assert_eq!(e.code, "agent.channel_out_of_scope");

    // One with that name where it may read: no mention of the other.
    let here = open(&mut c, "owner", general, "Same name");
    let t = to_helper(&c);
    change(&mut c, "owner", here, t);
    let core = &c.node("helper").unwrap().core;
    let r = tools::read_messages(core, "Same name", 10, now_ms()).unwrap();
    assert_eq!(r.task.unwrap(), "open (assigned to you)");
    let ids: Vec<String> = list(&mut c, true).into_iter().map(|t| t.id).collect();
    assert_eq!(ids, [&here.to_hex()[..16]]);
}

#[test]
fn a_request_the_community_has_not_confirmed_is_not_acted_on() {
    // Bob may tell the agent what to do. He is banned, and a request of his
    // turns up that the server hasn't placed before or after the ban: it
    // may be backdated.
    let dir = tempfile::tempdir().unwrap();
    let (mut c, general) = setup(dir.path(), 1255, false);
    let (bob, agent) = (c.identity("bob").unwrap(), c.identity("helper").unwrap());
    let may = Scope {
        users: vec![bob],
        ..Scope::default()
    };
    let o = &mut c.node("owner").unwrap().core;
    o.certify_agent_with(agent, "helper", may.clone(), may)
        .unwrap();
    c.settle(MAX).unwrap();
    let task = open(&mut c, "owner", general, "Clean up");
    let task = task.to_hex()[..16].to_string();
    c.wait_can_post("bob", &general, MAX).unwrap();
    let ask = |c: &mut MemCommunity, status: &str, id: &EntryId| {
        let core = &mut c.node("helper").unwrap().core;
        let r = tools::update_task(core, &task, Some(status), None, &id.to_hex(), now_ms());
        r.map(|_| ()).map_err(|e| e.code)
    };
    let before = c.node("bob").unwrap().core.say(general, "start").unwrap();
    c.settle(MAX).unwrap();
    assert_eq!(ask(&mut c, "in progress", &before), Ok(()));
    c.settle(MAX).unwrap();

    // The owner and the agent lose their connection. Bob writes without
    // knowing of the ban, or says so: his request cites nothing newer than
    // what came before it, so by itself it looks fine.
    c.cut("owner").unwrap();
    c.cut("helper").unwrap();
    let late = c.node("bob").unwrap().core.say(general, "finish").unwrap();
    let o = &mut c.node("owner").unwrap().core;
    let ban = o.ban_member(bob, BanWith::default()).unwrap();
    assert!(c.hand_over("owner", "helper", &ban).unwrap());
    assert!(c.hand_over("bob", "helper", &late).unwrap());

    let status = c.node("helper").unwrap().core.store().status(&late);
    assert_eq!(status, Some(EntryStatus::Pending));
    let refused = Err("agent.untrusted_request");
    assert_eq!(ask(&mut c, "done", &late), refused);
}

#[test]
fn a_title_from_before_the_agent_joined_follows_the_history_permission() {
    // The admins would let it read history; its owner's word is still
    // needed, and `certify_agent` never gives it.
    let dir = tempfile::tempdir().unwrap();
    let (mut c, general) = setup(dir.path(), 1253, true);
    let o = &c.node("owner").unwrap().core;
    let (_, old) = o.thread("Old plans").unwrap();
    let new = open(&mut c, "owner", general, "New plans");
    for thread in [old, new] {
        let t = to_helper(&c);
        change(&mut c, "owner", thread, t);
    }
    let all = list(&mut c, false);
    assert_eq!(all.len(), 2, "it knows of both: they are its tasks");
    for t in all {
        let want = new.to_hex().starts_with(&t.id).then_some("New plans");
        assert_eq!(t.title.as_deref(), want);
    }
}
