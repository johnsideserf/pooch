//! Private conversations through the API that the app and the command line
//! use: the same calls and events as for channels, over real Iroh on
//! localhost, with the switch turned on.

#![allow(clippy::unwrap_used)]

mod common;

use std::time::{Duration, Instant};

use pooch_client::{
    ChannelInfo, ChannelKind, Client, Community, DeleteHere, Event, Host, MessageItem, MessageRef,
    NewCommunity, OutboxStatus, PrivateDo, Standing,
};
use tokio::sync::broadcast::Receiver;

const WAIT: Duration = Duration::from_secs(60);

struct Pack {
    dirs: Vec<tempfile::TempDir>,
    host: Host,
    all: Vec<Community>,
}

/// The owner and some more people, all in one community.
async fn pack(names: &[&str]) -> Pack {
    pooch_core::mail::switch::turn_on();
    let mut dirs = vec![tempfile::tempdir().unwrap()];
    let oc = Client::open(Some(dirs[0].path())).unwrap();
    oc.create_community(&NewCommunity {
        name: "pack".into(),
        history_for_new_members: true,
        retention_days: None,
        local_only: true,
        your_name: Some(names[0].into()),
    })
    .unwrap();
    common::save_code(&oc);
    let host = oc.start_host(None).await.unwrap();
    let owner = oc.open_community(None).await.unwrap();
    assert!(owner.wait_caught_up(WAIT).await.unwrap());
    let link = owner.create_invite(7, None).await.unwrap();
    let mut all = vec![owner];
    for name in &names[1..] {
        let d = tempfile::tempdir().unwrap();
        let c = Client::open(Some(d.path())).unwrap();
        all.push(c.join(&link, "laptop", Some(name)).await.unwrap());
        dirs.push(d);
    }
    let p = Pack { dirs, host, all };
    // Everybody knows everybody's name.
    for c in &p.all {
        until("the names", async || {
            let m = c.members().await.unwrap();
            let named = names.iter().filter(|n| {
                let named = |m: &&pooch_client::MemberInfo| m.person.name == **n;
                m.iter().any(|m| m.is_you) && m.iter().find(named).is_some()
            });
            named.count() == names.len() - 1
        })
        .await;
    }
    p
}

impl Pack {
    async fn id(&self, n: usize) -> String {
        self.all[n].me().await.unwrap().person.id
    }

    async fn stop(self) {
        for c in self.all {
            c.close().await;
        }
        self.host.stop().await.unwrap();
        drop(self.dirs);
    }
}

async fn until(what: &str, mut good: impl AsyncFnMut() -> bool) {
    let end = Instant::now() + WAIT;
    while !good().await {
        assert!(Instant::now() < end, "never: {what}");
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
}

async fn all(c: &Community, talk: &str) -> Vec<MessageItem> {
    let page = c.messages(talk, None, 50).await;
    let all = page.map(|p| p.messages).unwrap_or_default();
    all.into_iter().filter(|m| !m.deleted).collect()
}

async fn texts(c: &Community, talk: &str) -> Vec<String> {
    let all = all(c, talk).await;
    all.into_iter().map(|m| m.text).collect()
}

fn standing(m: &MessageItem) -> Option<Standing> {
    m.private.as_ref().unwrap().state.clone()
}

/// The next event that `want` takes.
async fn event<T>(rx: &mut Receiver<Event>, what: &str, want: impl Fn(Event) -> Option<T>) -> T {
    let next = async {
        loop {
            if let Some(t) = want(rx.recv().await.unwrap()) {
                return t;
            }
        }
    };
    let found = tokio::time::timeout(WAIT, next).await;
    found.unwrap_or_else(|_| panic!("no event: {what}"))
}

async fn talk_of(c: &Community) -> Vec<ChannelInfo> {
    let all = c.channels().await.unwrap().into_iter();
    all.filter(|c| c.kind == ChannelKind::Dm).collect()
}

/// Two people: writing, answering, changing, reacting, taking back. All of it
/// with the calls and events a screen uses for channels too.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_people_write_to_each_other() {
    let p = pack(&["Ana", "Bob", "Cleo"]).await;
    let [ana, bob, cleo] = &p.all[..] else {
        unreachable!()
    };
    let (ana_id, bob_id) = (p.id(0).await, p.id(1).await);
    let (mut ana_ev, mut bob_ev) = (ana.subscribe(), bob.subscribe());
    let dm = ana.open_dm(std::slice::from_ref(&bob_id)).await.unwrap();
    assert_eq!(dm.kind, ChannelKind::Dm);
    assert_eq!(dm.label, "@Bob");
    assert!(dm.private.as_ref().unwrap().cant_write.is_none());
    // Nobody else hears that it was opened, and Bob neither.
    assert!(talk_of(bob).await.is_empty());
    // It is there from now on, and opening it again opens the same.
    assert_eq!(talk_of(ana).await.len(), 1);
    let again = ana.open_dm(std::slice::from_ref(&bob_id)).await.unwrap();
    assert_eq!(again.id, dm.id);

    let sent = ana.send(&dm.id, "at eight?", None).await.unwrap();
    let (new, first) = event(&mut bob_ev, "her message", |e| match e {
        Event::Message { channel, message } if channel == dm.id => Some((channel, message)),
        _ => None,
    })
    .await;
    assert_eq!((new.as_str(), first.text.as_str()), (&*dm.id, "at eight?"));
    assert_eq!(first.author.id, ana_id);
    assert!(!first.mine && standing(&first).is_none());
    assert_eq!(talk_of(bob).await[0].label, "@Ana");
    // Her tick.
    let st = ana.wait_sent(sent.item, WAIT).await.unwrap();
    assert!(matches!(st, OutboxStatus::Delivered { .. }), "{st:?}");
    event(&mut ana_ev, "the tick", |e| match e {
        Event::Edited { message, .. } if standing(&message) == Some(Standing::Sent) => Some(()),
        _ => None,
    })
    .await;

    // He answers and reacts, she changes hers.
    let target = || MessageRef::Id(first.id.clone());
    bob.send(&dm.id, "yes", Some(target())).await.unwrap();
    bob.react(&dm.id, target(), "👍", true).await.unwrap();
    ana.edit(&dm.id, target(), "at nine?").await.unwrap();
    until("the change", async || {
        texts(bob, &dm.id).await == ["at nine?", "yes"]
    })
    .await;
    until("the reaction", async || {
        let all = all(ana, &dm.id).await;
        all[0].reactions.len() == 1 && all.len() == 2
    })
    .await;
    let now = all(ana, &dm.id).await;
    assert!(now[0].edited && now[0].mine);
    assert_eq!(now[1].reply_to.as_ref(), Some(&first.id));

    // She takes it back: gone on both sides.
    ana.delete(&dm.id, target()).await.unwrap();
    until("it is gone", async || texts(bob, &dm.id).await == ["yes"]).await;
    assert_eq!(texts(ana, &dm.id).await, ["yes"]);
    // A file goes nowhere, and the text doesn't go without it.
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("cake.txt");
    std::fs::write(&path, b"flour, eggs").unwrap();
    let file = pooch_client::NewFile {
        path,
        name: "cake.txt".into(),
        ..Default::default()
    };
    let msg = pooch_client::NewMessage {
        text: "as promised".into(),
        ..Default::default()
    };
    let e = ana.post_files(&dm.id, msg, vec![file]).await.unwrap_err();
    assert_eq!(e.code, "private.no_files");
    assert!(!texts(ana, &dm.id).await.contains(&"as promised".into()));
    // Cleo has nothing, and can't look.
    assert!(talk_of(cleo).await.is_empty());
    assert!(cleo.messages(&dm.id, None, 10).await.is_err());
    // The names the command line uses.
    assert_eq!(texts(bob, "@Ana").await, ["yes"]);
    let short = format!("dm-{}", &dm.id[..8]);
    assert_eq!(texts(bob, &short).await, ["yes"]);
    p.stop().await;
}

/// What waits shows at once, can be written differently or thrown away, and
/// goes out later. The next page is the one before.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_waits_shows_and_can_be_changed() {
    let p = pack(&["Ana", "Bob"]).await;
    let [ana, bob] = &p.all[..] else {
        unreachable!()
    };
    let dm = ana.open_dm(&[p.id(1).await]).await.unwrap();
    for n in 0..4 {
        ana.send(&dm.id, &format!("{n}"), None).await.unwrap();
    }
    until("four", async || texts(bob, &dm.id).await.len() == 4).await;
    let page = bob.messages(&dm.id, None, 2).await.unwrap();
    assert!(page.more_before);
    let older = bob.messages(&dm.id, Some(&page.messages[0].id), 2).await;
    let older = older.unwrap();
    let older: Vec<_> = older.messages.iter().map(|m| m.text.as_str()).collect();
    assert_eq!(older, ["0", "1"]);

    ana.set_offline(true).await.unwrap();
    until("offline", async || !ana.is_caught_up().await.unwrap()).await;
    let first = ana.messages(&dm.id, None, 9).await.unwrap().messages;
    let target = MessageRef::Id(first[0].id.clone());
    ana.edit(&dm.id, target, "zero").await.unwrap();
    let a = ana.send(&dm.id, "a", None).await.unwrap();
    let b = ana.send(&dm.id, "b", None).await.unwrap();
    assert!(matches!(a.status, OutboxStatus::Sending { .. }), "{a:?}");
    // (Its number never means something else in a channel.)
    assert!(a.item >= 1 << 52 && a.item < 1 << 53);
    let pending = ana.messages(&dm.id, None, 9).await.unwrap().pending;
    assert_eq!(pending.len(), 3, "{pending:?}");
    let waits = MessageRef::Pending(a.item);
    ana.edit(&dm.id, waits.clone(), "A").await.unwrap();
    let no = ana.react(&dm.id, waits, "👍", true).await.unwrap_err();
    assert!(no.message.contains("hasn't gone out"), "{no:?}");
    ana.discard(b.item).await.unwrap();
    ana.set_offline(false).await.unwrap();
    until("the rest", async || {
        texts(bob, &dm.id).await == ["zero", "1", "2", "3", "A"]
    })
    .await;
    p.stop().await;
}

/// A group of three: everybody gets it, one who is banned gets no more, and
/// it says so. Deleting here only.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_group_and_somebody_who_is_banned() {
    let p = pack(&["Ana", "Bob", "Cleo"]).await;
    let [ana, bob, cleo] = &p.all[..] else {
        unreachable!()
    };
    let ids = [p.id(1).await, p.id(2).await];
    let g = ana.open_dm(&ids).await.unwrap();
    assert_eq!(g.members.len(), 3);
    assert_eq!(ana.open_dm(&ids).await.unwrap().id, g.id, "the same people");
    ana.send(&g.id, "picnic", None).await.unwrap();
    for c in [bob, cleo] {
        until("both", async || texts(c, &g.id).await == ["picnic"]).await;
    }
    // One here only.
    let one = all(bob, &g.id).await[0].id.clone();
    assert_eq!(
        bob.private_ask(&g.id, &one).await.unwrap(),
        DeleteHere::OnlyHere
    );
    let forget = PrivateDo::DeleteHere {
        channel: g.id.clone(),
        message: one,
    };
    bob.private_do(forget).await.unwrap();
    assert!(texts(bob, &g.id).await.is_empty());
    assert_eq!(texts(cleo, &g.id).await, ["picnic"]);

    let mut ev = ana.subscribe();
    ana.ban_member(&ids[0], None, false).await.unwrap();
    let info = event(&mut ev, "the conversation changed", |e| match e {
        Event::ChannelChanged { channel } if channel.id == g.id => Some(channel),
        _ => None,
    })
    .await;
    let info = info.private.unwrap();
    assert_eq!(
        info.notes,
        ["Bob isn't in this community any more and gets nothing."]
    );
    assert!(info.cant_write.is_none());
    ana.ban_member(&ids[1], None, false).await.unwrap();
    until("nobody is left", async || {
        let all = talk_of(ana).await;
        all[0].private.as_ref().unwrap().cant_write.is_some()
    })
    .await;
    // Nobody is left. What is in the list can still be read by its name.
    assert_eq!(talk_of(ana).await[0].label, g.label);
    let typed = g.label.replace(", ", ",");
    for name in [&g.label, &typed] {
        assert!(texts(ana, name).await.contains(&"picnic".into()), "{name}");
    }
    let e = ana.send(&g.id, "hello?", None).await.unwrap_err();
    assert!(e.message.contains("any more"), "{e:?}");
    p.stop().await;
}

/// Damaged files: the community opens, the conversation says so, and
/// starting anew works from the same place.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn damaged_files_are_told_and_can_be_left_behind() {
    let mut p = pack(&["Ana", "Bob"]).await;
    let dm = p.all[0].open_dm(&[p.id(1).await]).await.unwrap();
    p.all[0].send(&dm.id, "hi", None).await.unwrap();
    until("there", async || texts(&p.all[1], &dm.id).await == ["hi"]).await;
    assert!(p.all[1].private_notes().await.unwrap().trouble.is_none());
    let bob = p.all.pop().unwrap();
    bob.close().await;
    let client = Client::open(Some(p.dirs[1].path())).unwrap();
    let me = pooch_store::paths::me_dir(p.dirs[1].path(), &client.communities().unwrap()[0].id);
    let file = me.join("private/private.keys");
    std::fs::remove_file(&file).unwrap();
    let bob = client.open_community(None).await.unwrap();
    let t = bob.private_notes().await.unwrap().trouble.unwrap();
    assert!(t.message.contains("Nothing was deleted"), "{t:?}");
    assert!(t.can_start_anew);
    bob.private_do(PrivateDo::StartAnew).await.unwrap();
    assert!(bob.private_notes().await.unwrap().trouble.is_none());
    assert!(bob.wait_caught_up(WAIT).await.unwrap());
    p.all[0].send(&dm.id, "again", None).await.unwrap();
    until("it goes on", async || {
        texts(&bob, &dm.id).await.contains(&"again".to_string())
    })
    .await;
    p.all.push(bob);
    p.stop().await;
}
