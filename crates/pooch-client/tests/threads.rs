//! Threads and tasks through the client API (spike 12), over real Iroh on
//! localhost: what an app sees and is told, connected and offline.

#![allow(clippy::unwrap_used)]

mod common;

use std::time::{Duration, Instant};

use pooch_client::{
    ChannelKind, Client, Community, Event, MessageRef, NewCommunity, OutboxKind, OutboxStatus,
    TaskUpdate, ThreadInfo,
};
use tokio::sync::broadcast::Receiver;
use tokio::sync::broadcast::error::RecvError;

const WAIT: Duration = Duration::from_secs(30);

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

async fn general(c: &Community) -> String {
    let until = Instant::now() + WAIT;
    loop {
        let all = c.channels().await.unwrap();
        let found = all.into_iter().find(|x| x.label == "#general");
        if let Some(ch) = found.filter(|x| x.keys_ready) {
            return ch.id;
        }
        assert!(Instant::now() < until, "#general never became ready");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

async fn delivered(c: &Community, item: u64) -> String {
    match c.wait_sent(item, WAIT).await.unwrap() {
        OutboxStatus::Delivered { message_id } => message_id,
        other => panic!("not delivered: {other:?}"),
    }
}

fn thread_of(e: &Event, title: &str, ok: impl Fn(&ThreadInfo) -> bool) -> bool {
    matches!(e, Event::Thread { thread } if thread.title == title && ok(thread))
}

fn set(status: Option<&str>, assignee: Option<&str>, due: Option<&str>) -> TaskUpdate {
    TaskUpdate {
        status: status.map(Into::into),
        assignee: assignee.map(Into::into),
        due: due.map(Into::into),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn threads_and_tasks_through_the_api() {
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
    let _host = oc.start_host(None).await.unwrap();
    let owner = oc.open_community(Some("pack")).await.unwrap();
    assert!(owner.wait_caught_up(WAIT).await.unwrap());
    let link = owner.create_invite(7, None).await.unwrap();
    let bob = Client::open(Some(b.path()))
        .unwrap()
        .join(&link, "laptop", None)
        .await
        .unwrap();
    let mut heard = owner.subscribe();
    let g = general(&bob).await;
    general(&owner).await;
    let bob_id = bob.me().await.unwrap().person.id;

    // Started online: the other side hears of it, plain.
    let q = bob.send(&g, "**Garden** party?", None).await.unwrap();
    let root = delivered(&bob, q.item).await;
    let title = bob.suggest_title(&g, &root).await.unwrap();
    assert_eq!(title, "Garden party?");
    let s = bob
        .start_thread(&g, MessageRef::Id(root.clone()), &title)
        .await
        .unwrap();
    delivered(&bob, s.entry.item).await;
    let e = wait_event(&mut heard, "the thread", |e| {
        thread_of(e, &title, |t| t.task.is_none())
    })
    .await;
    let Event::Thread { thread } = e else {
        panic!()
    };
    assert_eq!(thread.root, MessageRef::Id(root.clone()));
    let id = thread.id.clone();

    // A reply counts, and is unread for the other one only.
    let q = bob.send(&id, "I'll bring cake", None).await.unwrap();
    delivered(&bob, q.item).await;
    wait_event(&mut heard, "the reply", |e| {
        thread_of(e, &title, |t| t.replies == 1 && t.others_ts.is_some())
    })
    .await;
    assert_eq!(bob.threads(&g).await.unwrap()[0].others_ts, None);

    // Made a task: a line for the thread, and the fields.
    let change = set(Some("in progress"), Some(&bob_id), Some("2027-01-05"));
    owner.update_task(&id, change).await.unwrap();
    let e = wait_event(&mut heard, "the change", |e| {
        matches!(e, Event::TaskChange { .. })
    })
    .await;
    let Event::TaskChange { thread, change } = e else {
        panic!()
    };
    assert_eq!((thread.as_str(), change.first), (id.as_str(), true));
    assert_eq!(change.status.as_deref(), Some("in progress"));
    assert_eq!(change.due.unwrap().day.as_deref(), Some("2027-01-05"));
    let page = owner.messages(&id, None, 50).await.unwrap();
    assert_eq!(page.channel.kind, ChannelKind::Thread);
    assert_eq!(page.channel.parent.as_deref(), Some(g.as_str()));
    assert_eq!(page.root.unwrap().id, root);
    assert_eq!(page.changes.len(), 1);
    let task = page.thread.unwrap().task.unwrap();
    assert_eq!(task.assignee.unwrap().id, bob_id);
    assert_eq!(task.due.as_deref(), Some("2027-01-05"));
    let shown = owner.messages(&g, None, 50).await.unwrap();
    let m = shown.messages.iter().find(|m| m.id == root).unwrap();
    assert_eq!(m.threads.len(), 1);

    // Bad input, in plain words.
    for (change, code) in [
        (set(Some("maybe"), None, None), "task.bad_status"),
        (set(None, None, Some("Friday")), "task.bad_date"),
    ] {
        assert_eq!(owner.update_task(&id, change).await.unwrap_err().code, code);
    }
    let who = owner.readers(&id).await.unwrap();
    assert_eq!(who.len(), 2);

    // Offline: a thread, what is said in it and its task, all under the ID
    // it has until it is sent.
    bob.set_offline(true).await.unwrap();
    let mut told = bob.subscribe();
    let s = bob
        .start_thread(&g, MessageRef::Id(root.clone()), "Music")
        .await
        .unwrap();
    assert!(s.thread.waiting);
    assert_eq!(s.entry.kind, OutboxKind::Thread);
    assert_eq!(s.entry.thread.as_ref(), Some(&s.thread.id));
    let waiting = s.thread.id.clone();
    let said = bob.send(&waiting, "A band?", None).await.unwrap();
    bob.update_task(&waiting, set(Some("open"), None, None))
        .await
        .unwrap();
    let page = bob.messages(&waiting, None, 50).await.unwrap();
    assert_eq!((page.messages.len(), page.pending.len()), (0, 2));
    assert_eq!(page.root.unwrap().id, root);
    assert!(page.thread.unwrap().task.unwrap().waiting);
    bob.set_offline(false).await.unwrap();
    let e = wait_event(&mut told, "the thread was sent", |e| {
        thread_of(e, "Music", |t| !t.waiting)
    })
    .await;
    let Event::Thread { thread } = e else {
        panic!()
    };
    assert_eq!(thread.was.as_ref(), Some(&waiting));
    assert_ne!(thread.id, waiting);
    delivered(&bob, said.item).await;
    wait_event(&mut heard, "what was said in it", |e| {
        matches!(e, Event::Message { channel, message }
            if *channel == thread.id && message.text == "A band?")
    })
    .await;
    // The old ID still leads there.
    let page = bob.messages(&waiting, None, 50).await.unwrap();
    assert_eq!(page.channel.id, thread.id);
    assert_eq!(page.messages.len(), 1);

    // Thrown away before it was sent: it is gone, and says so.
    bob.set_offline(true).await.unwrap();
    let s = bob
        .start_thread(&g, MessageRef::Id(root), "Never mind")
        .await
        .unwrap();
    bob.discard(s.entry.item).await.unwrap();
    wait_event(&mut told, "discarded", |e| {
        matches!(e, Event::Outbox { item }
            if item.status == OutboxStatus::Discarded
                && item.thread.as_ref() == Some(&s.thread.id))
    })
    .await;
    assert_eq!(bob.threads(&g).await.unwrap().len(), 2);
    assert!(bob.messages(&s.thread.id, None, 50).await.is_err());
    bob.close().await;
    owner.close().await;
}
