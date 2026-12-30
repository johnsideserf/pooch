//! The spike-3 checkpoint (protocol-outline §18): two people and an agent
//! work a task thread (open, assign, post, in progress, done); person B
//! goes offline mid-way and comes back to backfill; every node ends with
//! the same entries, the same verdicts and the same resolved state.
//!
//! Spike 4: every body is sealed with MLS-derived period keys; both
//! versions check the server's stored entries hold no plaintext of a known
//! message while the server, a key-holding member in default mode, reads
//! it.
//!
//! Two versions:
//! - `sim`: the in-memory network, deterministic, the agent acting
//!   through the same tool functions the MCP server calls;
//! - `iroh`: real Iroh and the community's own relay on localhost, the
//!   agent driven by an in-process MCP client. Every node has its own data
//!   directory and store; they run as tasks in one process.

#![allow(clippy::unwrap_used)]

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use pooch_core::group::Groups;
use pooch_core::memnet::MemCommunity;
use pooch_core::net::{HostStart, JoinAs, Session, identity_of, join, start_host};
use pooch_core::profile::{Profile, Settings};
use pooch_core::setup::{HostSetup, create_community};
use pooch_log::{ChannelView, CommunityStore, LogRef};
use pooch_mcp::{PoochMcp, spawn_pump, tools};
use pooch_wire::body::TaskStatus;
use pooch_wire::{EntryId, LogId};
use rmcp::model::{CallToolRequestParams, ClientConfig};
use rmcp::{ClientHandler, ServiceExt};
use serde_json::{Value, json};
use tokio::sync::Mutex;

const TASK: &str = "Write release notes";
const WAIT: Duration = Duration::from_secs(30);

fn all_ids(store: &CommunityStore) -> BTreeSet<EntryId> {
    let mut ids: BTreeSet<EntryId> = store
        .membership()
        .entries()
        .iter()
        .map(|e| e.id())
        .collect();
    for l in store.content_logs() {
        let log = match l {
            LogRef::Membership | LogRef::Keys(_) => continue,
            LogRef::Channel(c) => c,
            LogRef::Thread { thread, .. } => thread,
        };
        ids.extend(store.display_order(&log).unwrap_or_default());
    }
    ids
}

/// Asserts that `stores` agree with `reference` on entries, verdicts and
/// resolved state, and that the task (read with the server's keys, as
/// `opened`) ended done and assigned to `agent`.
fn assert_converged(
    reference: &CommunityStore,
    opened: &ChannelView,
    stores: &[(&str, &CommunityStore)],
    thread: &LogId,
    agent: &pooch_wire::IdentityId,
) {
    let ids = all_ids(reference);
    let task = opened.task.clone().unwrap();
    assert_eq!(task.status, TaskStatus::Done);
    assert_eq!(task.assignee, Some(*agent));
    for (name, s) in stores {
        assert_eq!(all_ids(s), ids, "{name}: same entries");
        for id in &ids {
            assert_eq!(
                s.status(id),
                reference.status(id),
                "{name}: verdict of {id}"
            );
        }
        // Without keys every replica folds the same sealed entries.
        assert_eq!(
            s.channel_view(thread),
            reference.channel_view(thread),
            "{name}: same thread"
        );
        assert_eq!(
            s.membership().state(),
            reference.membership().state(),
            "{name}: same membership"
        );
    }
}

/// Spike 4: the server stores only sealed bodies (no plaintext of a
/// known message anywhere in its entries), yet as a key-holding member in
/// default mode it can read them.
fn assert_sealed_but_readable(store: &CommunityStore, opened: &ChannelView, secret: &str) {
    let mut sealed = 0;
    for id in all_ids(store) {
        let e = store.get(&id).unwrap();
        assert!(
            !e.bytes()
                .windows(secret.len())
                .any(|w| w == secret.as_bytes()),
            "plaintext in a stored entry"
        );
        sealed += usize::from(e.entry().epoch.is_some());
    }
    assert!(sealed > 0);
    assert!(opened.messages.iter().any(|m| m.text == secret));
    assert_eq!(opened.hidden, 0);
}

#[test]
fn checkpoint_sim() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = MemCommunity::new(dir.path(), "pack", 42).unwrap();
    let link = c.invite(None).unwrap();
    c.join("bob", &link, None).unwrap();
    let owner = c.identity("owner").unwrap();
    c.join("helper", &link, Some(owner)).unwrap();
    let agent = c.identity("helper").unwrap();

    // A ("owner") certifies the agent, opens and assigns the task, asks.
    // Spike 4: the agent has no history permission; it reads the period
    // current at its add and what follows. Wait until everyone's keys are
    // current.
    let a = &mut c.node("owner").unwrap().core;
    a.certify_agent(agent, "helper").unwrap();
    let general = a.channel("general").unwrap();
    c.settle(1500).unwrap();
    for who in ["owner", "bob", "helper"] {
        c.wait_can_post(who, &general, 1500).unwrap();
    }
    let a = &mut c.node("owner").unwrap().core;
    let thread = a.open_task(general, TASK).unwrap();
    a.set_task(thread, None, Some(Some(agent))).unwrap();
    let ask = a.say(thread, "helper: please draft them").unwrap();
    c.settle(1500).unwrap();

    // B posts, then goes offline.
    c.node("bob")
        .unwrap()
        .core
        .say(thread, "I'll review the draft")
        .unwrap();
    c.settle(1500).unwrap();
    c.go_offline("bob").unwrap();

    // The agent reads (with trust tags) and acts, through the tool layer.
    let now = pooch_core::entries::now_ms();
    let h = &mut c.node("helper").unwrap().core;
    let read = tools::read_messages(h, TASK, 50, now).unwrap();
    let tag = |t: &str| {
        read.messages
            .iter()
            .find(|m| m.text == t)
            .map(|m| m.trust.clone())
    };
    assert_eq!(
        tag("helper: please draft them").as_deref(),
        Some("owner (verified)")
    );
    assert_eq!(tag("I'll review the draft").as_deref(), Some("untrusted"));
    let ask_id = &ask.to_hex()[..16];
    tools::update_task(h, TASK, Some("in progress"), None, ask_id, now).unwrap();
    tools::post_message(
        h,
        TASK,
        "Draft: invites, device add, doctor.",
        Some(ask_id),
        now,
    )
    .unwrap();
    c.settle(1500).unwrap();

    // A finishes the task while B is away.
    let a = &mut c.node("owner").unwrap().core;
    a.say(thread, "Looks good, thanks").unwrap();
    a.set_task(thread, Some(TaskStatus::Done), None).unwrap();
    c.settle(1500).unwrap();

    // B comes back, reopening its profile from disk, and backfills.
    c.come_back("bob").unwrap();
    c.settle(2000).unwrap();

    let stores: Vec<(&str, &CommunityStore)> = c
        .nodes
        .iter()
        .map(|(n, node)| (n.as_str(), node.core.store()))
        .collect();
    assert_eq!(stores.len(), 3);
    let opened = c.host.groups().view(c.host.store(), &thread).unwrap();
    assert_converged(c.host.store(), &opened, &stores, &thread, &agent);
    assert_sealed_but_readable(c.host.store(), &opened, "helper: please draft them");
    // Every member reads the whole thread too.
    for (name, node) in &c.nodes {
        let v = node.core.view(&thread).unwrap();
        assert_eq!(v.hidden, 0, "{name}");
        assert!(v.messages.iter().any(|m| m.text == "Looks good, thanks"));
    }
}

#[derive(Clone, Default)]
struct Client;

impl ClientHandler for Client {
    fn get_info(&self) -> ClientConfig {
        ClientConfig::default()
    }
}

async fn call(
    client: &rmcp::service::RunningService<rmcp::RoleClient, Client>,
    tool: &str,
    args: Value,
) -> String {
    let Value::Object(map) = args else {
        panic!("args must be an object")
    };
    let r = client
        .call_tool(CallToolRequestParams::new(tool.to_string()).with_arguments(map))
        .await
        .unwrap();
    let text = r
        .content
        .first()
        .and_then(|c| c.as_text())
        .map(|t| t.text.clone())
        .unwrap_or_default();
    assert!(!r.is_error.unwrap_or(false), "{tool}: {text}");
    text
}

fn sees(s: &pooch_core::member::MemberCore, thread: &LogId, text: &str) -> bool {
    s.view(thread)
        .is_some_and(|v| v.messages.iter().any(|m| m.text == text))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn checkpoint_iroh() {
    let a_dir = tempfile::tempdir().unwrap();
    let b_dir = tempfile::tempdir().unwrap();
    let created = create_community(
        a_dir.path(),
        &HostSetup {
            name: "pack".into(),
            settings: Settings::default(),
            bind_ip: std::net::Ipv4Addr::LOCALHOST.into(),
            relay_port: 0,
            quic_port: 0,
            port_mapping: false,
            backup_relay: None,
            device_name: "a's laptop".into(),
            owner_name: None,
        },
    )
    .unwrap();
    // Nobody can be invited before the owner has saved a recovery code.
    let code = created.code_to_save().unwrap().text();
    let answers = [0, 1].map(|n| (n, code.group(n)));
    created.code_saved(&answers).unwrap();
    let host = start_host(
        &created.host_dir,
        HostStart {
            port_mapping: Some(false),
            ..HostStart::default()
        },
    )
    .await
    .unwrap();

    // Person A (the owner, already a member), person B and A's agent.
    let mut a = Session::open(&created.me_dir, WAIT).await.unwrap();
    a.wait_synced(WAIT).await.unwrap();
    let mut b = join(
        b_dir.path(),
        &host.link,
        JoinAs::Person {
            device_name: "b's laptop".into(),
        },
        WAIT,
    )
    .await
    .unwrap();
    b.wait_synced(WAIT).await.unwrap();
    let b_me = b.core.profile().dir().to_path_buf();
    let owner = identity_of(&created.me_dir).unwrap();
    let mut agent = join(
        a_dir.path(),
        &host.link,
        JoinAs::Agent {
            name: "helper".into(),
            owner,
        },
        WAIT,
    )
    .await
    .unwrap();
    agent.wait_synced(WAIT).await.unwrap();
    let agent_id = agent.core.identity();
    a.wait(WAIT, "A to see the agent join", |c| {
        c.store().membership().state().is_member(&agent_id)
    })
    .await
    .unwrap();
    let cert = a.core.certify_agent(agent_id, "helper").unwrap();
    a.wait_acked(cert, WAIT).await.unwrap();

    // Spike 4: A and B post as soon as their own keys are current, without
    // waiting for the Commit that adds the agent. Whichever epoch they
    // seal to, the one before the add or after it, the agent reads it: the
    // server grants every joiner the current period (decided 21 Dec
    // 2026).
    let general = a.core.channel("general").unwrap();
    a.wait_can_post(general, WAIT).await.unwrap();
    b.wait_can_post(general, WAIT).await.unwrap();

    // Open, assign, ask.
    let thread = a.core.open_task(general, TASK).unwrap();
    a.core.set_task(thread, None, Some(Some(agent_id))).unwrap();
    let ask = a.core.say(thread, "helper: please draft them").unwrap();
    a.wait_acked(ask, WAIT).await.unwrap();

    // B sees it, posts, and goes offline.
    b.wait(WAIT, "B to see the ask", |c| {
        sees(c, &thread, "helper: please draft them")
    })
    .await
    .unwrap();
    let note = b.core.say(thread, "I'll review the draft").unwrap();
    b.wait_acked(note, WAIT).await.unwrap();
    let b_said = format!(
        "note epoch {:?}; B: {}",
        b.core.store().get(&note).map(|e| e.entry().epoch),
        b.core.groups().describe(b.core.store(), &general)
    );
    b.close().await;

    // The agent, over MCP.
    if let Err(e) = agent
        .wait(WAIT, "the agent to catch up", |c| {
            c.store()
                .membership()
                .state()
                .agents
                .contains_key(&c.identity())
                && sees(c, &thread, "helper: please draft them")
                && sees(c, &thread, "I'll review the draft")
        })
        .await
    {
        let grants = agent
            .core
            .store()
            .key_entries()
            .iter()
            .filter(|e| e.entry().kind == pooch_wire::Kind::HISTORY_GRANT)
            .count();
        panic!(
            "{e}\n{b_said}\nagent: has note {}, hidden {:?}, grants in log {grants}, history keys {}, {}",
            agent.core.store().contains(&note),
            agent.core.view(&thread).map(|v| v.hidden),
            agent.core.groups().engine().history_key_count(),
            agent.core.groups().describe(agent.core.store(), &general)
        );
    }
    let backend = Arc::new(Mutex::new(agent));
    let pump = spawn_pump(backend.clone());
    let (server_io, client_io) = tokio::io::duplex(1 << 16);
    let server = PoochMcp::new(backend.clone());
    tokio::spawn(async move {
        if let Ok(s) = server.serve(server_io).await {
            let _ = s.waiting().await;
        }
    });
    let client = Client.serve(client_io).await.unwrap();
    let text = call(&client, "read_messages", json!({"channel": TASK})).await;
    let v: Value = serde_json::from_str(&text).unwrap();
    let msgs = v["messages"].as_array().unwrap();
    let find = |t: &str| msgs.iter().find(|m| m["text"] == t).cloned().unwrap();
    assert_eq!(
        find("helper: please draft them")["trust"],
        "owner (verified)"
    );
    assert_eq!(find("I'll review the draft")["trust"], "untrusted");
    let ask_id = find("helper: please draft them")["id"]
        .as_str()
        .unwrap()
        .to_string();
    call(
        &client,
        "update_task",
        json!({"task": TASK, "status": "in progress", "on_behalf_of": ask_id}),
    )
    .await;
    call(
        &client,
        "post_message",
        json!({"channel": TASK, "text": "Draft: invites, device add, doctor.", "on_behalf_of": ask_id}),
    )
    .await;

    // A sees the draft and closes the task.
    a.wait(WAIT, "A to see the draft", |c| {
        sees(c, &thread, "Draft: invites, device add, doctor.")
    })
    .await
    .unwrap();
    a.core.say(thread, "Looks good, thanks").unwrap();
    let done = a
        .core
        .set_task(thread, Some(TaskStatus::Done), None)
        .unwrap();
    a.wait_acked(done, WAIT).await.unwrap();

    // B comes back and backfills.
    let mut b = Session::open(&b_me, WAIT).await.unwrap();
    b.wait_synced(WAIT).await.unwrap();
    b.wait(WAIT, "B to backfill", |c| {
        c.view(&thread)
            .and_then(|v| v.task)
            .is_some_and(|t| t.status == TaskStatus::Done)
    })
    .await
    .unwrap();

    // Everyone settles, then compare.
    {
        let mut g = backend.lock().await;
        g.wait_synced(WAIT).await.unwrap();
    }
    a.wait_synced(WAIT).await.unwrap();
    b.wait_synced(WAIT).await.unwrap();
    client.cancel().await.unwrap();
    pump.abort();
    let agent_ids;
    let agent_state;
    {
        let g = backend.lock().await;
        agent_ids = all_ids(g.core.store());
        agent_state = g.core.store().membership().state();
    }
    a.close().await;
    b.close().await;
    host.stop().await.unwrap();

    // Reopen every stored profile from disk and compare.
    let (hp, host_store) = Profile::open(&created.host_dir).unwrap();
    let (_ap, a_store) = Profile::open(&created.me_dir).unwrap();
    let (_bp, b_store) = Profile::open(&b_me).unwrap();
    // The server's own saved keys open the thread.
    let opened = Groups::load(&hp)
        .unwrap()
        .view(&host_store, &thread)
        .unwrap();
    assert_converged(
        &host_store,
        &opened,
        &[("A", &a_store), ("B", &b_store)],
        &thread,
        &agent_id,
    );
    assert_sealed_but_readable(&host_store, &opened, "helper: please draft them");
    assert_eq!(agent_ids, all_ids(&host_store), "agent: same entries");
    assert_eq!(agent_state, host_store.membership().state());
}
