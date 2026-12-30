//! What notifications need from the client API (spike 13), over real Iroh
//! on localhost: when missed messages end and new ones begin, who a thread
//! is for, who gave out a task, and the "For you" list.

#![allow(clippy::unwrap_used)]

mod common;

use std::time::{Duration, Instant};

use pooch_client::{
    Client, Community, Event, ForYouKind, MessageRef, NewCommunity, NewMessage, OutboxStatus,
    TaskUpdate, ThreadInfo,
};
use tokio::sync::broadcast::Receiver;
use tokio::sync::broadcast::error::RecvError;

const WAIT: Duration = Duration::from_secs(30);

/// The events up to and with the first that is wanted.
async fn events_until(
    rx: &mut Receiver<Event>,
    what: &str,
    want: impl Fn(&Event) -> bool,
) -> Vec<Event> {
    let until = Instant::now() + WAIT;
    let mut out = Vec::new();
    loop {
        let left = until.saturating_duration_since(Instant::now());
        match tokio::time::timeout(left, rx.recv()).await {
            Ok(Ok(e)) => {
                let done = want(&e);
                out.push(e);
                if done {
                    return out;
                }
            }
            Ok(Err(RecvError::Lagged(_))) => {}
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

async fn say(c: &Community, to: &str, text: &str, mention: &[&str]) -> String {
    let m = NewMessage {
        text: text.into(),
        mentions: mention.iter().map(|m| m.to_string()).collect(),
        ..NewMessage::default()
    };
    let item = c.post(to, m).await.unwrap().item;
    delivered(c, item).await
}

fn assign(to: &str) -> TaskUpdate {
    TaskUpdate {
        status: Some("open".into()),
        assignee: Some(to.into()),
        due: None,
    }
}

fn is_message(e: &Event, wanted: &str) -> bool {
    matches!(e, Event::Message { message, .. } if message.text == wanted)
}

async fn thread_when(
    c: &Community,
    channel: &str,
    what: &str,
    ok: impl Fn(&ThreadInfo) -> bool,
) -> ThreadInfo {
    let until = Instant::now() + WAIT;
    loop {
        let all = c.threads(channel).await.unwrap();
        if let Some(t) = all.into_iter().find(|t| ok(t)) {
            return t;
        }
        assert!(Instant::now() < until, "never happened: {what}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_was_missed_ends_once_and_what_is_for_you_is_listed() {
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
    let g = general(&bob).await;
    general(&owner).await;
    let owner_id = owner.me().await.unwrap().person.id;
    let bob_id = bob.me().await.unwrap().person.id;
    // Joining is catching up too: not what this is about.
    let until = Instant::now() + WAIT;
    while bob.is_catching_up().await.unwrap() {
        assert!(Instant::now() < until, "joining never ended");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let mut heard = bob.subscribe();

    // Away: that's "catching up" until everything is here.
    bob.set_offline(true).await.unwrap();
    events_until(&mut heard, "offline", |e| {
        matches!(e, Event::Connection { status } if *status != pooch_client::ConnectionStatus::Online)
    })
    .await;
    assert!(bob.is_catching_up().await.unwrap());
    let one = say(&owner, &g, "missed, for you", &[&bob_id]).await;
    say(&owner, &g, "missed", &[]).await;
    bob.set_offline(false).await.unwrap();
    let seen = events_until(&mut heard, "caught up", |e| *e == Event::CaughtUp).await;
    // What was missed comes before that, never after.
    for text in ["missed, for you", "missed"] {
        assert!(seen.iter().any(|e| is_message(e, text)), "{text}: {seen:?}");
    }
    assert!(!bob.is_catching_up().await.unwrap());

    // What is said now is new, and nothing says "caught up" again.
    say(&owner, &g, "live", &[]).await;
    let seen = events_until(&mut heard, "the live one", |e| is_message(e, "live")).await;
    assert!(!seen.contains(&Event::CaughtUp), "{seen:?}");

    // A thread is for whoever started it or wrote in it.
    let s = owner
        .start_thread(&g, MessageRef::Id(one.clone()), "The shed")
        .await
        .unwrap();
    delivered(&owner, s.entry.item).await;
    let t = thread_when(&bob, &g, "the thread", |t| t.title == "The shed").await;
    assert!(!t.joined);
    let mine = thread_when(&owner, &g, "its own", |t| !t.waiting).await;
    assert!(mine.joined);
    say(&owner, &t.id, "before you joined", &[]).await;
    let asked = |list: Vec<pooch_client::ForYou>| -> Vec<(ForYouKind, String)> {
        list.into_iter().map(|f| (f.kind, f.text)).collect()
    };
    thread_when(&bob, &g, "the reply", |t| t.replies == 1).await;
    let mention = (ForYouKind::Mention, "missed, for you".to_string());
    assert_eq!(
        asked(bob.for_you(50).await.unwrap()),
        std::slice::from_ref(&mention)
    );
    say(&bob, &t.id, "I can help", &[]).await;
    thread_when(&bob, &g, "joined", |t| t.joined).await;
    let list = bob.for_you(50).await.unwrap();
    let reply = list.iter().find(|f| f.kind == ForYouKind::Reply).unwrap();
    assert_eq!(reply.text, "before you joined");
    assert_eq!(reply.channel.id, t.id);
    assert_eq!(reply.channel.parent.as_deref(), Some(g.as_str()));
    assert_eq!(reply.channel.label, "#general");
    assert!(reply.message.is_some());

    // A task: who gave it is known; one you took yourself isn't news.
    owner.update_task(&t.id, assign(&bob_id)).await.unwrap();
    let has = |by: String| {
        move |t: &ThreadInfo| {
            let task = t.task.as_ref();
            task.and_then(|k| k.assigned_by.as_ref())
                .is_some_and(|p| p.id == by)
        }
    };
    let given = thread_when(&bob, &g, "the task", has(owner_id.clone())).await;
    assert!(given.task.unwrap().assigned_ts.is_some());
    let tasks = |list: &[pooch_client::ForYou]| {
        list.iter()
            .filter(|f| f.kind == ForYouKind::Task)
            .map(|f| f.by.id.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(tasks(&bob.for_you(50).await.unwrap()), [owner_id]);
    bob.update_task(&t.id, assign(&bob_id)).await.unwrap();
    thread_when(&bob, &g, "taken", has(bob_id.clone())).await;
    assert!(tasks(&bob.for_you(50).await.unwrap()).is_empty());

    // Newest first, no longer than asked for, and gone when deleted.
    let list = bob.for_you(50).await.unwrap();
    assert!(list.windows(2).all(|w| w[0].ts >= w[1].ts), "{list:?}");
    assert_eq!(bob.for_you(1).await.unwrap().len(), 1);
    owner.delete(&g, MessageRef::Id(one)).await.unwrap();
    let until = Instant::now() + WAIT;
    while asked(bob.for_you(50).await.unwrap()).contains(&mention) {
        assert!(Instant::now() < until, "a deleted message stayed");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    bob.close().await;
    owner.close().await;
}
