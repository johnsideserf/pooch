//! Through the client API, over real Iroh on localhost: the lines
//! about people are there for whoever asks for them, in the right channel,
//! and nothing that reads messages takes them for one.

#![allow(clippy::unwrap_used)]

mod common;

use std::time::{Duration, Instant};

use pooch_client::{
    Client, Community, Event, NewCommunity, OutboxStatus, PeopleLine, PeopleWhat, Role, SearchQuery,
};

const WAIT: Duration = Duration::from_secs(30);

/// Re-evaluates `cond` (which may `.await`) until it holds.
macro_rules! eventually {
    ($what:expr, $cond:expr) => {{
        let until = Instant::now() + WAIT;
        while !$cond {
            assert!(Instant::now() < until, "gave up waiting for {}", $what);
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }};
}

/// "Bob: Joined", or "Bob: Removed by Ana".
fn words(l: &PeopleLine) -> String {
    let by = l.by.as_ref();
    let by = by.map_or(String::new(), |b| format!(" by {}", b.name));
    format!("{}: {:?}{by}", l.who.name, l.what)
}

async fn lines(c: &Community, channel: &str) -> Vec<String> {
    let all = c.people_lines(channel).await.unwrap();
    all.iter().map(words).collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn lines_about_people_are_in_their_channel_and_are_not_messages() {
    let dirs = [(); 3].map(|()| tempfile::tempdir().unwrap());
    let client = |i: usize| Client::open(Some(dirs[i].path())).unwrap();
    let new = NewCommunity {
        name: "pack".into(),
        history_for_new_members: true,
        retention_days: None,
        local_only: true,
        your_name: Some("Ana".into()),
    };
    client(0).create_community(&new).unwrap();
    common::save_code(&client(0));
    let host = client(0).start_host(None).await.unwrap();
    let ana = client(0).open_community(None).await.unwrap();
    assert!(ana.wait_caught_up(WAIT).await.unwrap());
    let link = ana.create_invite(7, None).await.unwrap();
    let bob = client(1).join(&link, "laptop", Some("Bob")).await.unwrap();
    let cleo = client(2).join(&link, "laptop", Some("Cleo")).await.unwrap();
    let mut heard = bob.subscribe();
    eventually!("both to have joined", {
        lines(&bob, "general").await == ["you: Joined", "Cleo: Joined"]
    });
    eventually!(
        "Ana to see their names",
        lines(&ana, "general").await == ["Bob: Joined", "Cleo: Joined"]
    );

    // A channel for some: who is added shows there and nowhere else.
    let bob_id = bob.me().await.unwrap().person.id;
    let cleo_id = cleo.me().await.unwrap().person.id;
    let plans = ana.create_channel("plans", true).await.unwrap().id;
    let add = [bob_id.clone()];
    ana.set_channel_members(&plans, &add, &[]).await.unwrap();
    assert_eq!(lines(&ana, &plans).await, ["Bob: Added by you"]);
    assert_eq!(lines(&ana, "general").await.len(), 2);
    eventually!(
        "Bob to see it",
        bob.channels().await.unwrap().iter().any(|c| c.id == plans)
    );
    assert_eq!(lines(&bob, &plans).await, ["you: Added by Ana"]);

    // A role, and somebody who goes.
    ana.set_role(&bob_id, Role::Mod).await.unwrap();
    ana.set_nickname(&cleo_id, Some("Cee")).await.unwrap();
    ana.remove_member(&cleo_id, false).await.unwrap();
    let role = PeopleWhat::Role {
        from: Role::Member,
        to: Role::Mod,
    };
    assert_eq!(
        lines(&ana, "general").await,
        [
            "Bob: Joined".to_string(),
            "Cee: Joined".into(),
            format!("Bob: {role:?} by you"),
            "Cee: Removed by you".into(),
        ],
        "names as they are now"
    );
    eventually!("Bob to hear", lines(&bob, "general").await.len() == 4);
    // She has a notice instead.
    eventually!("Cleo to be out", {
        let status = cleo.connection().await.unwrap();
        matches!(status, pooch_client::ConnectionStatus::Ended { .. })
    });
    assert!(
        !lines(&cleo, "general")
            .await
            .contains(&"you: Removed by Ana".into())
    );

    // Not one of them is a message, or was told as one.
    let q = ana.send("general", "hello", None).await.unwrap();
    let sent = ana.wait_sent(q.item, WAIT).await.unwrap();
    assert!(matches!(sent, OutboxStatus::Delivered { .. }), "{sent:?}");
    eventually!("the message", {
        let page = bob.messages("general", None, 100).await.unwrap();
        page.messages.iter().any(|m| m.text == "hello")
    });
    let page = bob.messages("general", None, 100).await.unwrap();
    let texts: Vec<&str> = page.messages.iter().map(|m| m.text.as_str()).collect();
    assert_eq!(texts, ["Welcome to pack!", "hello"]);
    assert!(page.changes.is_empty());
    let mut told = Vec::new();
    while let Ok(e) = heard.try_recv() {
        if let Event::Message { message, .. } = e {
            told.push(message.text);
        }
    }
    assert!(told.iter().all(|t| texts.contains(&t.as_str())), "{told:?}");
    assert!(bob.for_you(50).await.unwrap().is_empty());
    for text in ["joined", "removed", "Cleo"] {
        let q = SearchQuery {
            text: text.into(),
            ..SearchQuery::default()
        };
        assert_eq!(bob.search(&q).await.unwrap().hits.len(), 0, "{text}");
    }
    for c in [ana, bob, cleo] {
        c.close().await;
    }
    host.stop().await.unwrap();
}
