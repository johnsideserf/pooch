//! Moderation through the client API (spike 10), over real Iroh on
//! localhost: what an app is told to offer, what it hears, and what the
//! person affected sees.

#![allow(clippy::unwrap_used)]

mod common;

use std::time::{Duration, Instant};

use pooch_client::{
    CleanUpState, Client, Community, ConnectionStatus, DeleteWindow, EndedHow, Event, Host,
    LinksOff, MemberInfo, MessageItem, MessageRef, NewCommunity, OutboxStatus, Role,
};
use tokio::sync::broadcast::Receiver;
use tokio::sync::broadcast::error::{RecvError, TryRecvError};

const WAIT: Duration = Duration::from_secs(30);

/// Re-evaluates `cond` (which may `.await`) until it holds.
macro_rules! eventually {
    ($what:expr, $cond:expr) => {{
        let until = Instant::now() + WAIT;
        loop {
            if $cond {
                break;
            }
            assert!(Instant::now() < until, "gave up waiting for {}", $what);
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }};
}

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

struct Pack {
    dirs: (tempfile::TempDir, tempfile::TempDir),
    host: Host,
    ana: Community,
    bob: Community,
    /// The link Bob joined with: still open.
    link: String,
}

async fn pack() -> Pack {
    let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let oc = Client::open(Some(a.path())).unwrap();
    oc.create_community(&NewCommunity {
        name: "pack".into(),
        history_for_new_members: true,
        retention_days: None,
        local_only: true,
        your_name: Some("Ana".into()),
    })
    .unwrap();
    common::save_code(&oc);
    let host = oc.start_host(None).await.unwrap();
    let ana = oc.open_community(None).await.unwrap();
    assert!(ana.wait_caught_up(WAIT).await.unwrap());
    let link = ana.create_invite(7, None).await.unwrap();
    let bob = Client::open(Some(b.path()))
        .unwrap()
        .join(&link, "bob's laptop", Some("Bob"))
        .await
        .unwrap();
    assert!(bob.wait_caught_up(WAIT).await.unwrap());
    let p = Pack {
        dirs: (a, b),
        host,
        ana,
        bob,
        link,
    };
    eventually!("Ana to see Bob", p.seen_by_ana("Bob").await.is_some());
    p
}

impl Pack {
    async fn seen_by_ana(&self, name: &str) -> Option<MemberInfo> {
        self.ana
            .members()
            .await
            .unwrap()
            .into_iter()
            .find(|m| m.profile_name.as_deref() == Some(name))
    }

    async fn stop(self) {
        self.ana.close().await;
        self.bob.close().await;
        self.host.stop().await.unwrap();
    }
}

async fn post(c: &Community, text: &str) {
    let q = c.send("general", text, None).await.unwrap();
    let st = c.wait_sent(q.item, WAIT).await.unwrap();
    assert!(matches!(st, OutboxStatus::Delivered { .. }), "{st:?}");
}

async fn general(c: &Community) -> Vec<MessageItem> {
    c.messages("general", None, 100).await.unwrap().messages
}

async fn ended(c: &Community) -> Option<EndedHow> {
    match c.connection().await.unwrap() {
        ConnectionStatus::Ended { how, .. } => Some(how),
        _ => None,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_app_offers_what_the_role_allows_and_hears_of_changes() {
    let p = pack().await;
    let mut heard = p.bob.subscribe();
    let bob = p.bob.me().await.unwrap().person.id;
    let ana = p.ana.me().await.unwrap().person.id;

    // The owner may do everything about Bob, Bob nothing about anyone, and
    // nobody anything about themselves.
    let seen = p.seen_by_ana("Bob").await.unwrap();
    assert!(seen.can.remove && seen.can.ban && !seen.can.unban);
    assert_eq!(seen.can.roles, [Role::Mod, Role::Admin]);
    for m in p.bob.members().await.unwrap() {
        assert_eq!(m.can, Default::default(), "{m:?}");
    }
    assert_eq!(p.ana.me().await.unwrap().can, Default::default());
    let can_moderate = async |c: &Community| c.channels().await.unwrap()[0].can_moderate;
    assert!(can_moderate(&p.ana).await && !can_moderate(&p.bob).await);
    for e in [
        p.bob.remove_member(&ana, false).await.unwrap_err(),
        p.bob.ban_member(&ana, None, true).await.unwrap_err(),
        p.bob.set_role(&bob, Role::Admin).await.unwrap_err(),
        p.bob.banned().await.map(drop).unwrap_err(),
        p.bob.moderation_log().await.map(drop).unwrap_err(),
        p.bob.turn_off_links().await.unwrap_err(),
    ] {
        assert!(!e.message.is_empty() && e.code != "client.closed", "{e:?}");
    }

    // Made a moderator: Bob's app hears it, and that he may now moderate
    // the channel, without asking.
    let m = p.ana.set_role("Bob", Role::Mod).await.unwrap();
    assert_eq!(m.role, Role::Mod);
    wait_event(
        &mut heard,
        "Bob's role",
        |e| matches!(e, Event::MemberChanged { member } if member.is_you && member.role == Role::Mod),
    )
    .await;
    eventually!("Bob to moderate", can_moderate(&p.bob).await);
    // Still nothing about the owner.
    let owner = p.bob.find_person(&ana).await.unwrap();
    assert_eq!(owner.can, Default::default());

    // Bob deletes Ana's message; Ana's app says a moderator did.
    post(&p.ana, "off topic").await;
    eventually!(
        "Bob to see it",
        general(&p.bob).await.iter().any(|m| m.text == "off topic")
    );
    let m = general(&p.bob)
        .await
        .into_iter()
        .find(|m| m.text == "off topic")
        .unwrap();
    let q = p
        .bob
        .delete("general", MessageRef::Id(m.id.clone()))
        .await
        .unwrap();
    p.bob.wait_sent(q.item, WAIT).await.unwrap();
    eventually!(
        "Ana to see it removed",
        general(&p.ana).await.iter().any(|x| x.id == m.id
            && x.deleted
            && x.text.is_empty()
            && x.removed_by.as_ref().is_some_and(|by| by.id == bob))
    );
    // One's own deletion isn't "removed by a moderator".
    post(&p.ana, "typo").await;
    let mine = general(&p.ana)
        .await
        .into_iter()
        .find(|m| m.text == "typo")
        .unwrap();
    p.ana
        .delete("general", MessageRef::Id(mine.id.clone()))
        .await
        .unwrap();
    eventually!(
        "it to go",
        general(&p.ana)
            .await
            .iter()
            .any(|m| m.id == mine.id && m.deleted && m.removed_by.is_none())
    );

    let log = p.ana.moderation_log().await.unwrap();
    let lines: Vec<String> = log
        .iter()
        .map(|l| format!("{} {} {} {}", l.by.name, l.action, l.target.name, l.detail))
        .collect();
    assert_eq!(
        lines,
        [
            "Bob deleted a message by you in #general",
            "you made Bob a moderator (before: member)",
        ]
    );
    p.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_removed_person_is_told_keeps_what_they_have_and_can_come_back() {
    let p = pack().await;
    post(&p.ana, "before").await;
    eventually!(
        "Bob to read it",
        general(&p.bob).await.iter().any(|m| m.text == "before")
    );
    let mut heard = p.bob.subscribe();
    p.ana.remove_member("Bob", false).await.unwrap();
    assert_eq!(p.ana.links_off().await.unwrap(), LinksOff::None);
    let e = wait_event(&mut heard, "the end", |e| {
        matches!(
            e,
            Event::Connection {
                status: ConnectionStatus::Ended { .. }
            }
        )
    })
    .await;
    let Event::Connection {
        status: ConnectionStatus::Ended { how, message },
    } = e
    else {
        unreachable!()
    };
    assert_eq!(how, EndedHow::Removed);
    assert!(message.starts_with("You've been removed from this community."));

    // His history stays; posting says why not; nothing sounds like a
    // fault, and nothing tries to connect again.
    assert!(general(&p.bob).await.iter().any(|m| m.text == "before"));
    let e = p.bob.send("general", "hello?", None).await.unwrap_err();
    assert_eq!(e.code, "member.removed", "{e:?}");
    tokio::time::sleep(Duration::from_secs(2)).await;
    loop {
        match heard.try_recv() {
            Ok(Event::DoctorWarning { finding }) => panic!("{finding:?}"),
            Ok(Event::Connection { status }) => {
                assert!(
                    matches!(status, ConnectionStatus::Ended { .. }),
                    "{status:?}"
                )
            }
            Ok(_) | Err(TryRecvError::Lagged(_)) => {}
            Err(_) => break,
        }
    }

    // Asking again: still out.
    p.bob.check_again().await.unwrap();
    eventually!("the answer", ended(&p.bob).await == Some(EndedHow::Removed));
    // The link he came with is no use to him; a new one is.
    let e = p.bob.rejoin(&p.link).await.unwrap_err();
    assert_eq!(e.code, "invite.before_removal", "{e:?}");
    assert_eq!(ended(&p.bob).await, Some(EndedHow::Removed));
    let link = p.ana.create_invite(7, Some(1)).await.unwrap();
    assert_eq!(
        Client::community_of_link(&link).unwrap(),
        p.bob.info().id,
        "how an app knows it is this one"
    );
    p.bob.rejoin(&link).await.unwrap();
    assert!(p.bob.wait_caught_up(WAIT).await.unwrap());
    eventually!(
        "Bob to be back as himself",
        p.seen_by_ana("Bob")
            .await
            .is_some_and(|m| m.role == Role::Member)
    );
    eventually!("his keys", p.bob.channels().await.unwrap()[0].keys_ready);
    post(&p.bob, "back").await;
    p.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_ban_with_clean_up_through_the_api() {
    let p = pack().await;
    for i in 0..12 {
        post(&p.bob, &format!("spam {i}")).await;
    }
    eventually!(
        "Ana to see it all",
        general(&p.ana)
            .await
            .iter()
            .filter(|m| m.text.starts_with("spam"))
            .count()
            == 12
    );
    let mut heard = p.ana.subscribe();
    let bob = p.bob.me().await.unwrap().person.id;
    let m = p
        .ana
        .ban_member("Bob", Some(DeleteWindow::Hour), true)
        .await
        .unwrap();
    assert!(m.banned && m.role == Role::Removed && m.can.unban && !m.can.ban);
    // The answer about the links and the end of the clean-up, in any order.
    let (mut links, mut done) = (None, None);
    while links.is_none() || done.is_none() {
        let e = wait_event(&mut heard, "links off and the clean-up", |e| {
            matches!(e, Event::LinksOff { .. })
                || matches!(e, Event::CleanUp { clean_up } if clean_up.state != CleanUpState::Working)
        })
        .await;
        match e {
            Event::LinksOff { links: l } => links = Some(l),
            Event::CleanUp { clean_up } => done = Some(clean_up),
            _ => {}
        }
    }
    // The host's first link and the one Bob used.
    assert_eq!(links, Some(LinksOff::Done { count: 2 }));
    let done = done.unwrap();
    assert_eq!(
        (done.state, done.done, done.who.id.as_str()),
        (CleanUpState::Finished, 12, bob.as_str())
    );
    let gone = general(&p.ana).await;
    assert_eq!(gone.iter().filter(|m| m.removed_by.is_some()).count(), 12);

    eventually!(
        "Bob to hear it",
        ended(&p.bob).await == Some(EndedHow::Banned)
    );
    let list = p.ana.banned().await.unwrap();
    assert_eq!(list.len(), 1);
    assert!(list[0].member.person.id == bob && list[0].by.as_ref().unwrap().name == "you");
    // The link is off for everybody now.
    let c = tempfile::tempdir().unwrap();
    let e = Client::open(Some(c.path()))
        .unwrap()
        .join(&p.link, "x", None)
        .await
        .unwrap_err();
    assert_eq!(e.code, "invite.withdrawn", "{e:?}");

    // A new link doesn't let Bob in; after an unban, one does. Opening
    // his app again changes nothing about that.
    let id = p.bob.info().id.clone();
    let link = p.ana.create_invite(7, None).await.unwrap();
    let e = p.bob.rejoin(&link).await.unwrap_err();
    assert_eq!(e.code, "member.banned", "{e:?}");
    p.bob.close().await;
    let bc = Client::open(Some(p.dirs.1.path())).unwrap();
    let bob_again = bc.open_community(Some(&id)).await.unwrap();
    assert_eq!(ended(&bob_again).await, Some(EndedHow::Banned), "at once");
    bob_again.close().await;
    let m = p.ana.unban_member("Bob").await.unwrap();
    assert!(!m.banned && m.role == Role::Removed, "{m:?}");
    assert!(p.ana.banned().await.unwrap().is_empty());
    // Bob is quicker than any person here: let the server hear it first.
    eventually!(
        "the server to hear it",
        p.ana.wait_synced(WAIT).await.unwrap()
    );
    let link = p.ana.create_invite(7, None).await.unwrap();
    let bob_again = bc.join(&link, "bob's laptop", None).await.unwrap();
    assert!(bob_again.wait_caught_up(WAIT).await.unwrap());
    assert_eq!(bob_again.me().await.unwrap().person.id, bob, "the same Bob");

    bob_again.close().await;
    p.ana.close().await;
    p.host.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_owner_is_asked_about_a_quarrel_in_plain_words() {
    let p = pack().await;
    let c = tempfile::tempdir().unwrap();
    let cleo = Client::open(Some(c.path()))
        .unwrap()
        .join(&p.link, "cleo's laptop", Some("Cleo"))
        .await
        .unwrap();
    assert!(cleo.wait_caught_up(WAIT).await.unwrap());
    eventually!("Ana to see Cleo", p.seen_by_ana("Cleo").await.is_some());
    p.ana.set_role("Bob", Role::Admin).await.unwrap();
    p.ana.set_role("Cleo", Role::Admin).await.unwrap();
    for who in [&p.bob, &cleo] {
        eventually!("both to be admins", {
            let all = who.members().await.unwrap();
            all.iter()
                .filter(|m| m.role == Role::Admin && m.profile_name.is_some())
                .count()
                == 2
        });
    }
    p.bob.set_offline(true).await.unwrap();
    cleo.set_offline(true).await.unwrap();
    p.bob.ban_member("Cleo", None, false).await.unwrap();
    cleo.ban_member("Bob", None, false).await.unwrap();
    p.bob.set_offline(false).await.unwrap();
    cleo.set_offline(false).await.unwrap();
    eventually!("the review", {
        let r = p.ana.reviews().await.unwrap();
        r.len() == 1 && r[0].people.len() == 2
    });

    let r = p.ana.reviews().await.unwrap().remove(0);
    assert!(r.you_decide);
    let says = |a: &str, b: &str| {
        format!(
            "{a} and {b} banned each other while disconnected. Both are ordinary members until you decide."
        )
    };
    assert!(
        r.text == says("Bob", "Cleo") || r.text == says("Cleo", "Bob"),
        "{}",
        r.text
    );
    assert!(r.people.iter().all(|x| x.ban && x.by.len() == 1));
    // The two are told that it isn't theirs to decide.
    eventually!("Bob to see it", !p.bob.reviews().await.unwrap().is_empty());
    let theirs = p.bob.reviews().await.unwrap().remove(0);
    assert!(!theirs.you_decide && theirs.text.ends_with("until the owner decides."));
    assert!(p.bob.decide_review("Cleo", true).await.is_err());

    let m = p.ana.decide_review("Bob", false).await.unwrap();
    assert!(m.role == Role::Member && !m.banned);
    let m = p.ana.decide_review("Cleo", true).await.unwrap();
    assert!(m.role == Role::Removed && m.banned);
    assert!(p.ana.reviews().await.unwrap().is_empty());
    eventually!(
        "Cleo to hear it",
        ended(&cleo).await == Some(EndedHow::Banned)
    );
    assert_eq!(ended(&p.bob).await, None);
    cleo.close().await;
    p.stop().await;
}
