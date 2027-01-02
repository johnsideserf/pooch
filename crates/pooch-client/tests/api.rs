//! Three people, each with their own data folder, driven only through the
//! client API over real Iroh on localhost: create and host, join, channels,
//! a restricted channel, a DM, edits, reactions, replies, paging, working
//! offline with queued posts, and the event stream throughout.

#![allow(clippy::unwrap_used)]

mod common;

use std::time::{Duration, Instant};

use pooch_client::{
    ChannelInfo, ChannelKind, Client, Community, ConnectionStatus, Event, MessageRef, NewCommunity,
    NewMessage, OutboxStatus, ReachCase, Role,
};
use tokio::sync::broadcast::Receiver;
use tokio::sync::broadcast::error::RecvError;

const WAIT: Duration = Duration::from_secs(30);

/// Waits for the first event matching `want`, skipping others.
async fn wait_event(rx: &mut Receiver<Event>, what: &str, want: impl Fn(&Event) -> bool) -> Event {
    let until = Instant::now() + WAIT;
    loop {
        let left = until.saturating_duration_since(Instant::now());
        match tokio::time::timeout(left, rx.recv()).await {
            Ok(Ok(e)) if want(&e) => return e,
            Ok(Ok(_)) | Ok(Err(RecvError::Lagged(_))) => {}
            Ok(Err(RecvError::Closed)) => panic!("event stream closed waiting for {what}"),
            Err(_) => panic!("no event: {what}"),
        }
    }
}

/// Waits until `c` sees `label` with current keys.
async fn channel_ready(c: &Community, label: &str) -> ChannelInfo {
    let until = Instant::now() + WAIT;
    loop {
        let found = c
            .channels()
            .await
            .unwrap()
            .into_iter()
            .find(|ch| ch.label == label && ch.keys_ready);
        if let Some(ch) = found {
            return ch;
        }
        assert!(Instant::now() < until, "{label} never became ready");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

async fn delivered(c: &Community, item: u64) -> String {
    match c.wait_sent(item, WAIT).await.unwrap() {
        OutboxStatus::Delivered { message_id } => message_id,
        other => panic!("not delivered: {other:?}"),
    }
}

fn is_msg(e: &Event, ch: &str, text: &str) -> bool {
    matches!(e, Event::Message { channel, message } if channel == ch && message.text == text)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn three_people_through_the_api_only() {
    let (a, b, c) = (
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
    );

    // The owner creates and hosts a community.
    let oc = Client::open(Some(a.path())).unwrap();
    let info = oc
        .create_community(&NewCommunity {
            name: "pack".into(),
            history_for_new_members: true,
            retention_days: None,
            local_only: true,
            your_name: None,
        })
        .unwrap();
    assert_eq!(oc.communities().unwrap(), vec![info.clone()]);
    common::save_code(&oc);
    let host = oc.start_host(None).await.unwrap();
    let owner = oc.open_community(Some("pack")).await.unwrap();
    let mut owner_ev = owner.subscribe();
    assert!(owner.wait_caught_up(WAIT).await.unwrap());
    wait_event(&mut owner_ev, "owner online", |e| {
        matches!(
            e,
            Event::Connection {
                status: ConnectionStatus::Online
            }
        )
    })
    .await;

    // Bob and carl join from a link the owner made through the API.
    let link = owner.create_invite(7, None).await.unwrap();
    let bob = Client::open(Some(b.path()))
        .unwrap()
        .join(&link, "bob's laptop", None)
        .await
        .unwrap();
    let mut bob_ev = bob.subscribe();
    let carl = Client::open(Some(c.path()))
        .unwrap()
        .join(&link, "carl's laptop", None)
        .await
        .unwrap();
    let mut carl_ev = carl.subscribe();
    let carl_id = carl.me().await.unwrap().person.id;
    let bob_id = bob.me().await.unwrap().person.id;
    wait_event(
        &mut owner_ev,
        "carl joined",
        |e| matches!(e, Event::MemberChanged { member } if member.person.id == carl_id),
    )
    .await;
    let members = owner.members().await.unwrap();
    assert_eq!(members.len(), 3, "{members:?}");
    assert_eq!(members[0].role, Role::Owner);
    assert!(members[0].is_you && members[0].person.name == "you");
    assert!(
        members[1..]
            .iter()
            .all(|m| m.role == Role::Member && !m.is_agent)
    );

    // #general: send, edit, react, reply.
    let general = channel_ready(&bob, "#general").await;
    channel_ready(&owner, "#general").await;
    channel_ready(&carl, "#general").await;
    let g = general.id.clone();
    let sent = bob.send(&g, "helo", None).await.unwrap();
    let hello = delivered(&bob, sent.item).await;
    wait_event(&mut owner_ev, "bob's message", |e| is_msg(e, &g, "helo")).await;
    let edit = bob
        .edit(&g, MessageRef::Id(hello[..12].into()), "hello")
        .await
        .unwrap();
    delivered(&bob, edit.item).await;
    let e = wait_event(&mut owner_ev, "the edit", |e| {
        matches!(e, Event::Edited { .. })
    })
    .await;
    let Event::Edited { message, .. } = e else {
        unreachable!()
    };
    assert_eq!(
        (message.id.as_str(), message.text.as_str(), message.edited),
        (hello.as_str(), "hello", true)
    );
    owner
        .react(&g, MessageRef::Id(hello.clone()), "👍", true)
        .await
        .unwrap();
    let e = wait_event(&mut bob_ev, "the reaction", |e| {
        matches!(e, Event::Reaction { .. })
    })
    .await;
    let Event::Reaction { message, .. } = e else {
        unreachable!()
    };
    assert_eq!(message.reactions[0].emoji, "👍");
    assert_eq!(message.reactions[0].by[0].name, owner_name(&bob).await);
    owner
        .send(&g, "hi bob", Some(MessageRef::Id(hello.clone())))
        .await
        .unwrap();
    let e = wait_event(&mut bob_ev, "the reply", |e| is_msg(e, &g, "hi bob")).await;
    let Event::Message { message, .. } = e else {
        unreachable!()
    };
    assert_eq!(message.reply_to.as_deref(), Some(hello.as_str()));

    // A restricted channel: bob in, carl out.
    let ops = owner.create_channel("ops", true).await.unwrap();
    assert_eq!(ops.kind, ChannelKind::Restricted);
    owner
        .set_channel_members(&ops.id, std::slice::from_ref(&bob_id), &[])
        .await
        .unwrap();
    wait_event(
        &mut bob_ev,
        "bob sees #ops",
        |e| matches!(e, Event::ChannelChanged { channel } if channel.id == ops.id),
    )
    .await;
    channel_ready(&bob, "#ops").await;
    let s = bob.send(&ops.id, "ops only", None).await.unwrap();
    delivered(&bob, s.item).await;
    wait_event(&mut owner_ev, "ops message", |e| {
        is_msg(e, &ops.id, "ops only")
    })
    .await;
    assert!(
        !carl
            .channels()
            .await
            .unwrap()
            .iter()
            .any(|ch| ch.id == ops.id)
    );
    assert!(carl.messages(&ops.id, None, 10).await.is_err());

    // A DM between bob and carl.
    let dm = bob.open_dm(std::slice::from_ref(&carl_id)).await.unwrap();
    assert_eq!(dm.kind, ChannelKind::Dm);
    let e = wait_event(
        &mut carl_ev,
        "carl sees the DM",
        |e| matches!(e, Event::ChannelChanged { channel } if channel.id == dm.id),
    )
    .await;
    let Event::ChannelChanged { channel } = e else {
        unreachable!()
    };
    assert!(channel.label.starts_with("@member-"), "{}", channel.label);
    channel_ready(&bob, &dm.label).await;
    let s = bob.send(&dm.id, "just us", None).await.unwrap();
    delivered(&bob, s.item).await;
    wait_event(&mut carl_ev, "the DM message", |e| {
        is_msg(e, &dm.id, "just us")
    })
    .await;
    assert!(
        owner.messages(&dm.id, None, 10).await.is_err(),
        "owner can't open it"
    );

    // Carl works offline: posts queue, then arrive in order.
    carl.set_offline(true).await.unwrap();
    wait_event(&mut carl_ev, "working offline", |e| {
        matches!(
            e,
            Event::Connection {
                status: ConnectionStatus::WorkingOffline
            }
        )
    })
    .await;
    let mut items = Vec::new();
    for i in 0..3 {
        let q = carl.send(&g, &format!("offline {i}"), None).await.unwrap();
        assert!(
            matches!(&q.status, OutboxStatus::Sending { waiting } if waiting == "waiting to connect"),
            "{q:?}"
        );
        items.push(q.item);
    }
    let page = carl.messages(&g, None, 50).await.unwrap();
    assert_eq!(page.pending.len(), 3, "shown as sending…");
    carl.set_offline(false).await.unwrap();
    for i in 0..3 {
        let text = format!("offline {i}");
        wait_event(&mut owner_ev, "carl's queued post", |e| {
            is_msg(e, &g, &text)
        })
        .await;
    }
    for item in items {
        delivered(&carl, item).await;
    }
    let delivered_events = wait_event(&mut carl_ev, "a delivered event", |e| {
        matches!(e, Event::Outbox { item } if matches!(item.status, OutboxStatus::Delivered { .. }))
    })
    .await;
    assert!(matches!(delivered_events, Event::Outbox { .. }));

    // Paging, newest first page, then older.
    let p1 = owner.messages(&g, None, 2).await.unwrap();
    let texts: Vec<&str> = p1.messages.iter().map(|m| m.text.as_str()).collect();
    assert_eq!(texts, ["offline 1", "offline 2"]);
    assert!(p1.more_before);
    let p2 = owner
        .messages(&g, Some(&p1.messages[0].id), 2)
        .await
        .unwrap();
    let texts: Vec<&str> = p2.messages.iter().map(|m| m.text.as_str()).collect();
    assert_eq!(texts, ["hi bob", "offline 0"]);

    // A doctor warning reaches the event stream.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let key = pooch_store::paths::me_dir(c.path(), &info.id).join("device.key");
        std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o644)).unwrap();
        carl.doctor().await.unwrap();
        wait_event(
            &mut carl_ev,
            "a doctor warning",
            |e| matches!(e, Event::DoctorWarning { finding } if finding.code == "keys.exposed"),
        )
        .await;
    }

    // Events serialise for an app bridge.
    let json = serde_json::to_string(&Event::Connection {
        status: ConnectionStatus::Online,
    })
    .unwrap();
    assert_eq!(json, r#"{"type":"connection","status":{"state":"online"}}"#);

    for x in [owner, bob, carl] {
        x.close().await;
    }
    host.stop().await.unwrap();
}

/// What a command like `pooch read` does: open, wait until online, look
/// once. Somebody new wrote meanwhile, so the keys for the message come
/// along with it, and have to be in use by then. Several rounds, because
/// it depends on when a tick falls.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_first_look_shows_what_a_newcomer_wrote() {
    let a = tempfile::tempdir().unwrap();
    let oc = Client::open(Some(a.path())).unwrap();
    oc.create_community(&NewCommunity {
        name: "pack".into(),
        history_for_new_members: true,
        retention_days: None,
        local_only: true,
        your_name: None,
    })
    .unwrap();
    common::save_code(&oc);
    let host = oc.start_host(None).await.unwrap();
    for round in 0..6 {
        let owner = oc.open_community(None).await.unwrap();
        assert!(owner.wait_caught_up(WAIT).await.unwrap());
        let link = owner.create_invite(7, None).await.unwrap();
        owner.close().await;

        let b = tempfile::tempdir().unwrap();
        let new = Client::open(Some(b.path()))
            .unwrap()
            .join(&link, "laptop", None)
            .await
            .unwrap();
        channel_ready(&new, "#general").await;
        let text = format!("hello {round}");
        let sent = new.send("general", &text, None).await.unwrap();
        delivered(&new, sent.item).await;
        new.close().await;

        let owner = oc.open_community(None).await.unwrap();
        assert!(owner.wait_online(WAIT).await.unwrap());
        let page = owner.messages("general", None, 20).await.unwrap();
        assert_eq!(page.hidden, 0, "round {round}");
        assert_eq!(page.messages.last().unwrap().text, text);
        owner.close().await;
    }
    host.stop().await.unwrap();
}

/// Coming back after others changed things: once `wait_caught_up` says
/// yes, what happened while away is already there (a one-shot command
/// like `pooch channel list` relies on this).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn caught_up_means_what_happened_while_away_is_here() {
    let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let oc = Client::open(Some(a.path())).unwrap();
    oc.create_community(&NewCommunity {
        name: "pack".into(),
        history_for_new_members: true,
        retention_days: None,
        local_only: true,
        your_name: None,
    })
    .unwrap();
    common::save_code(&oc);
    let host = oc.start_host(None).await.unwrap();
    let owner = oc.open_community(None).await.unwrap();
    assert!(owner.wait_caught_up(WAIT).await.unwrap());
    let link = owner.create_invite(7, None).await.unwrap();
    let bob = Client::open(Some(b.path()))
        .unwrap()
        .join(&link, "bob's laptop", None)
        .await
        .unwrap();
    assert!(bob.wait_caught_up(WAIT).await.unwrap());
    bob.close().await;
    owner.close().await;

    for round in 0..3 {
        // Like `pooch channel create`: open, change, close, exit.
        let name = format!("away{round}");
        let owner = oc.open_community(None).await.unwrap();
        assert!(owner.wait_caught_up(WAIT).await.unwrap());
        owner.create_channel(&name, false).await.unwrap();
        owner.close().await;
        let bob = Client::open(Some(b.path()))
            .unwrap()
            .open_community(None)
            .await
            .unwrap();
        assert!(bob.wait_caught_up(WAIT).await.unwrap());
        let labels: Vec<String> = bob
            .channels()
            .await
            .unwrap()
            .into_iter()
            .map(|c| c.label)
            .collect();
        assert!(
            labels.contains(&format!("#{name}")),
            "round {round}: {labels:?}"
        );
        bob.close().await;
    }
    host.stop().await.unwrap();
}

/// An unreachable host costs only the first try, and a post made then is
/// truthfully queued; it goes out once the host is back.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_unreachable_host_costs_only_the_first_try() {
    let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let oc = Client::open(Some(a.path())).unwrap();
    oc.create_community(&NewCommunity {
        name: "pack".into(),
        history_for_new_members: true,
        retention_days: None,
        local_only: true,
        your_name: None,
    })
    .unwrap();
    common::save_code(&oc);
    let host = oc.start_host(None).await.unwrap();
    let owner = oc.open_community(None).await.unwrap();
    assert!(owner.wait_caught_up(WAIT).await.unwrap());
    let link = owner.create_invite(7, None).await.unwrap();
    let bc = Client::open(Some(b.path())).unwrap();
    let bob = bc.join(&link, "bob's laptop", None).await.unwrap();
    assert!(bob.wait_caught_up(WAIT).await.unwrap());
    bob.close().await;
    // A connection that came up recorded how long it took.
    let bob = bc.open_community(None).await.unwrap();
    assert!(bob.wait_online(WAIT).await.unwrap());
    let general = channel_ready(&bob, "#general").await.id;
    let profile = pooch_store::paths::me_dir(b.path(), &bob.info().id).join("profile.json");
    bob.close().await;
    let json: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&profile).unwrap()).unwrap();
    let ms = json["last_connect_ms"]
        .as_u64()
        .expect("connect time recorded");
    assert!(ms < 30_000, "{ms} ms");
    let bob = bc.open_community(None).await.unwrap();
    assert_eq!(bob.first_try(), pooch_client::first_try_for(Some(ms)));
    bob.close().await;
    owner.close().await;
    host.stop().await.unwrap();

    // The host is gone: give up after the first try, not the full wait.
    let started = Instant::now();
    let bob = bc.open_community(None).await.unwrap();
    let first_try = bob.first_try();
    assert!(!bob.wait_online(WAIT).await.unwrap());
    let took = started.elapsed();
    assert!(
        took < first_try + Duration::from_secs(1),
        "gave up after {took:?} (first try {first_try:?})"
    );
    bob.set_offline(true).await.unwrap();
    let q = bob
        .send(&general, "while the host was down", None)
        .await
        .unwrap();
    assert!(
        matches!(&q.status, OutboxStatus::Sending { waiting } if waiting == "waiting to connect"),
        "{q:?}"
    );
    let closing = Instant::now();
    bob.close().await;
    assert!(
        closing.elapsed() < Duration::from_secs(1),
        "close took {:?}",
        closing.elapsed()
    );

    // The host comes back: the queued post goes out.
    let host = oc.start_host(None).await.unwrap();
    let bob = bc.open_community(None).await.unwrap();
    assert!(bob.wait_online(WAIT).await.unwrap());
    delivered(&bob, q.item).await;
    let page = bob.messages(&general, None, 10).await.unwrap();
    assert!(
        page.messages
            .iter()
            .any(|m| m.text == "while the host was down")
    );
    bob.close().await;
    host.stop().await.unwrap();
}

/// What the desktop app (spike 6) needs on top of spike 5: handles and
/// mentions, what a queued edit, reaction or reply points at, who is
/// connected to the host, the host's reach in plain words, and the
/// doctor's one safe repair.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn mentions_targets_host_status_and_fix() {
    let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let oc = Client::open(Some(a.path())).unwrap();
    let info = oc
        .create_community(&NewCommunity {
            name: "pack".into(),
            history_for_new_members: true,
            retention_days: None,
            local_only: true,
            your_name: None,
        })
        .unwrap();
    common::save_code(&oc);
    let host = oc.start_host(None).await.unwrap();
    let reach = host.reach_info();
    assert_eq!(reach.case, ReachCase::ThisComputer);
    assert!(!reach.outside_can_join);
    assert_eq!(reach.summary, host.reach());
    let owner = oc.open_community(None).await.unwrap();
    assert!(owner.wait_caught_up(WAIT).await.unwrap());
    let mut owner_ev = owner.subscribe();

    // A single-use link straight from the host (no connection needed).
    let link = host.create_invite(1, Some(1)).await.unwrap();
    let bc = Client::open(Some(b.path())).unwrap();
    let bob = bc.join(&link, "bob's laptop", None).await.unwrap();
    let mut bob_ev = bob.subscribe();
    let bob_me = bob.me().await.unwrap();
    assert_eq!(bob_me.person.name, "you");
    assert!(bob_me.handle.starts_with("member-"), "{}", bob_me.handle);
    wait_event(
        &mut owner_ev,
        "bob joined",
        |e| matches!(e, Event::MemberChanged { member } if member.person.id == bob_me.person.id),
    )
    .await;
    let seen = owner
        .members()
        .await
        .unwrap()
        .into_iter()
        .find(|m| m.person.id == bob_me.person.id)
        .unwrap();
    assert_eq!(
        (seen.handle.as_str(), seen.person.name.as_str()),
        (bob_me.handle.as_str(), bob_me.handle.as_str()),
        "everyone else calls bob by his handle"
    );
    let owner_me = owner.me().await.unwrap();
    assert!(owner_me.handle.starts_with("owner-"), "{}", owner_me.handle);

    // The host knows who is connected.
    let until = Instant::now() + WAIT;
    loop {
        let st = host.status().await.unwrap();
        if st.online.contains(&bob_me.person.id) && st.online.contains(&owner_me.person.id) {
            break;
        }
        assert!(Instant::now() < until, "never online: {st:?}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    // A mention, by handle; bob sees it as his.
    let g = channel_ready(&owner, "#general").await.id;
    channel_ready(&bob, "#general").await;
    let text = format!("@{} have a look", bob_me.handle);
    let s = owner
        .post(
            &g,
            NewMessage {
                text: text.clone(),
                reply_to: None,
                mentions: vec![bob_me.handle.clone()],
            },
        )
        .await
        .unwrap();
    let mentioned = delivered(&owner, s.item).await;
    let e = wait_event(&mut bob_ev, "the mention", |e| is_msg(e, &g, &text)).await;
    let Event::Message { message, .. } = e else {
        unreachable!()
    };
    assert!(message.mentions_you);
    assert_eq!(message.mentions.len(), 1);
    assert_eq!(message.mentions[0].name, "you");
    let mine = owner.messages(&g, None, 10).await.unwrap();
    let m = mine.messages.iter().find(|m| m.id == mentioned).unwrap();
    assert!(!m.mentions_you && m.mentions[0].id == bob_me.person.id);
    // Mentioning someone who isn't a member is refused in plain words.
    let err = owner
        .post(
            &g,
            NewMessage {
                text: "hello?".into(),
                reply_to: None,
                mentions: vec!["member-ffffff".into()],
            },
        )
        .await
        .unwrap_err();
    assert!(!err.message.is_empty() && !err.action.is_empty(), "{err:?}");

    // Queued items say what they point at.
    bob.set_offline(true).await.unwrap();
    let r = bob
        .react(&g, MessageRef::Id(mentioned.clone()), "🎉", true)
        .await
        .unwrap();
    assert_eq!(r.target, Some(MessageRef::Id(mentioned.clone())));
    assert_eq!((r.reaction_on, r.text.as_deref()), (Some(true), Some("🎉")));
    let first = bob.send(&g, "queued", None).await.unwrap();
    assert_eq!(first.target, None);
    let reply = bob
        .send(&g, "a reply to it", Some(MessageRef::Pending(first.item)))
        .await
        .unwrap();
    assert_eq!(reply.target, Some(MessageRef::Pending(first.item)));
    let edited = bob
        .edit(&g, MessageRef::Pending(first.item), "queued, then edited")
        .await
        .unwrap();
    assert_eq!(edited.item, first.item, "an unsent message is rewritten");
    assert_eq!(edited.text.as_deref(), Some("queued, then edited"));
    let json = serde_json::to_value(&reply).unwrap();
    assert_eq!(json["target"], serde_json::json!({ "pending": first.item }));
    bob.set_offline(false).await.unwrap();
    let first_id = delivered(&bob, first.item).await;
    delivered(&bob, reply.item).await;
    delivered(&bob, r.item).await;
    let e = wait_event(&mut owner_ev, "bob's reply", |e| {
        is_msg(e, &g, "a reply to it")
    })
    .await;
    let Event::Message { message, .. } = e else {
        unreachable!()
    };
    assert_eq!(message.reply_to.as_deref(), Some(first_id.as_str()));
    let page = owner.messages(&g, None, 10).await.unwrap();
    assert!(
        page.messages
            .iter()
            .any(|m| m.text == "queued, then edited")
    );

    // The doctor's one safe repair.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let key = pooch_store::paths::me_dir(b.path(), &info.id).join("device.key");
        std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o644)).unwrap();
        let found = bc.doctor().await.unwrap();
        assert!(found.iter().any(|f| f.code == "keys.exposed"));
        let fixed = bc.doctor_fix().await.unwrap();
        assert!(fixed.iter().any(|f| f.code == "keys.fixed"), "{fixed:?}");
        let mode = std::fs::metadata(&key).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }
    #[cfg(not(unix))]
    let _ = &info;

    bob.close().await;
    owner.close().await;
    host.stop().await.unwrap();
}

async fn owner_name(c: &Community) -> String {
    c.members()
        .await
        .unwrap()
        .into_iter()
        .find(|m| m.role == Role::Owner)
        .unwrap()
        .person
        .name
}

/// Both files with records are damaged. Whoever opens the community hears of
/// it, with what to do, and it opens.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn damaged_files_are_told_with_what_to_do() {
    let dir = tempfile::tempdir().unwrap();
    let c = Client::open(Some(dir.path())).unwrap();
    c.create_community(&NewCommunity {
        name: "pack".into(),
        history_for_new_members: true,
        retention_days: None,
        local_only: true,
        your_name: None,
    })
    .unwrap();
    let id = c.communities().unwrap()[0].id.clone();
    common::save_code(&c);
    let host = c.start_host(None).await.unwrap();
    let first = c.open_community(None).await.unwrap();
    channel_ready(&first, "#general").await;
    first.close().await;
    host.stop().await.unwrap();
    let me = pooch_store::paths::me_dir(dir.path(), &id);
    for file in ["outbox.kv", "mls.kv"] {
        std::fs::write(me.join(file), b"whatever it was").unwrap();
    }
    let here = c.open_offline(None).await.unwrap();
    let mut events = here.subscribe();
    for (code, words) in [
        ("outbox.damaged", "may be gone"),
        ("keys.lost", "encryption keys"),
    ] {
        let e = wait_event(
            &mut events,
            code,
            |e| matches!(e, Event::DoctorWarning { finding } if finding.code == code),
        )
        .await;
        let Event::DoctorWarning { finding } = e else {
            unreachable!()
        };
        assert!(finding.message.contains(words), "{}", finding.message);
        assert!(finding.action.is_some_and(|a| !a.contains('`')));
    }
    here.close().await;
}
