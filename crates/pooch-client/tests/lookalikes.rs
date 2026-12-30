//! Lookalike flags as an app sees them, over real Iroh on localhost: one
//! person's change can flag or clear someone else, and the app must hear
//! about both of them at once, not at the next reload.
//!
//! [`App`] keeps the member list as an app does: `members()` once, then
//! only events. After every change it must match a fresh `members()`.
//!
//! There's no way to ban in the API yet, so [`Pack::owner_signs`] writes
//! the ban with `pooch-core` directly, as the owner.

#![allow(clippy::unwrap_used)]

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

use pooch_client::{CautionKind, Client, Community, Event, Host, MemberInfo, NewCommunity};
use pooch_core::entries::{membership_entry, next_seq, now_ms};
use pooch_core::net::{JoinAs, Session, identity_of, join};
use pooch_core::profile::{Profile, parse_hash};
use pooch_wire::body::{Ban, Body, Unban};
use tempfile::TempDir;
use tokio::sync::broadcast::Receiver;
use tokio::sync::broadcast::error::TryRecvError;

const WAIT: Duration = Duration::from_secs(30);

/// "Ana" with a Cyrillic А.
const FAKE_ANA: &str = "\u{0410}na";

/// A hosted community whose owner is called Ana.
struct Pack {
    dir: TempDir,
    client: Client,
    id: String,
    host: Host,
}

impl Pack {
    async fn new() -> Pack {
        let dir = tempfile::tempdir().unwrap();
        let client = Client::open(Some(dir.path())).unwrap();
        let info = client
            .create_community(&NewCommunity {
                name: "pack".into(),
                history_for_new_members: true,
                retention_days: None,
                local_only: true,
                your_name: Some("Ana".into()),
            })
            .unwrap();
        common::save_code(&client);
        let host = client.start_host(None).await.unwrap();
        Pack {
            dir,
            client,
            id: info.id,
            host,
        }
    }

    /// The owner's app.
    async fn owner(&self) -> Community {
        let c = self.client.open_community(Some("pack")).await.unwrap();
        assert!(c.wait_caught_up(WAIT).await.unwrap());
        c
    }

    /// Someone joins under `name`. Their folder comes too: it goes away
    /// when dropped.
    async fn joins(&self, name: &str) -> (TempDir, Community) {
        let dir = tempfile::tempdir().unwrap();
        let link = self.host.create_invite(7, None).await.unwrap();
        let c = Client::open(Some(dir.path()))
            .unwrap()
            .join(&link, "laptop", Some(name))
            .await
            .unwrap();
        assert!(c.wait_caught_up(WAIT).await.unwrap());
        (dir, c)
    }

    /// The owner signs `body` and the server takes it. The owner's app
    /// must be closed.
    async fn owner_signs(&self, body: Body) {
        // First fetch what's happened since: only a member can be banned.
        self.owner().await.close().await;
        let me = pooch_store::paths::me_dir(self.dir.path(), &self.id);
        let id = {
            let (mut p, store) = Profile::open(&me).unwrap();
            let seq = next_seq(&store, &p.device.public(), p.config.next_seq);
            let author = p.config.identity_id().unwrap();
            let e = membership_entry(&store, &p.device, author, seq, &body, now_ms());
            p.config.next_seq = seq + 1;
            p.save_config().unwrap();
            p.persist(&[e.bytes().to_vec()]).unwrap();
            e.id()
        };
        let mut s = Session::open(&me, WAIT).await.unwrap();
        s.wait_acked(id, WAIT).await.unwrap();
        s.close().await;
    }
}

/// What an app knows about the members.
struct App {
    events: Receiver<Event>,
    members: BTreeMap<String, MemberInfo>,
}

impl App {
    async fn open(c: &Community) -> App {
        let events = c.subscribe();
        let members = c.members().await.unwrap();
        let mut app = App {
            events,
            members: members
                .into_iter()
                .map(|m| (m.person.id.clone(), m))
                .collect(),
        };
        app.hears();
        app
    }

    /// Takes in the events so far; returns who they were about.
    fn hears(&mut self) -> BTreeSet<String> {
        let mut about = BTreeSet::new();
        loop {
            match self.events.try_recv() {
                Ok(Event::MemberChanged { member }) => {
                    about.insert(member.person.id.clone());
                    self.members.insert(member.person.id.clone(), member);
                }
                Ok(_) => {}
                Err(TryRecvError::Empty | TryRecvError::Closed) => return about,
                Err(TryRecvError::Lagged(n)) => panic!("missed {n} events"),
            }
        }
    }

    /// Waits until `c` itself has the change, then takes in the events
    /// (sent before `members()` can show it) and checks that nothing is
    /// out of date. Returns who the events were about.
    async fn after(
        &mut self,
        c: &Community,
        what: &str,
        done: impl Fn(&[MemberInfo]) -> bool,
    ) -> BTreeSet<String> {
        let until = Instant::now() + WAIT;
        let fresh = loop {
            let now = c.members().await.unwrap();
            if done(&now) {
                break now;
            }
            assert!(Instant::now() < until, "gave up waiting for {what}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        };
        let about = self.hears();
        for m in &fresh {
            let known = self.members.get(&m.person.id);
            let key = |m: &MemberInfo| {
                let told = (m.lookalike, m.check, m.caution.clone());
                (m.person.name.clone(), m.handle.clone(), m.role, told)
            };
            assert_eq!(known.map(key), Some(key(m)), "out of date after {what}");
        }
        about
    }

    fn flagged(&self, id: &str) -> bool {
        self.members[id].lookalike
    }
}

async fn id_of(c: &Community) -> String {
    c.me().await.unwrap().person.id
}

/// `id` goes by `name` now.
fn called(id: &str, name: &str) -> impl Fn(&[MemberInfo]) -> bool {
    move |all| {
        all.iter()
            .any(|m| m.person.id == id && m.profile_name.as_deref() == Some(name))
    }
}

fn set(ids: &[&str]) -> BTreeSet<String> {
    ids.iter().map(|s| (*s).to_string()).collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn renaming_to_a_lookalike_flags_both_and_renaming_away_clears_both() {
    let pack = Pack::new().await;
    let ana = pack.owner().await;
    let (_dir, bob) = pack.joins("Bob").await;
    let (ana_id, bob_id) = (id_of(&ana).await, id_of(&bob).await);
    let mut app = App::open(&ana).await;
    app.after(&ana, "Bob joining", called(&bob_id, "Bob")).await;
    assert!(!app.flagged(&ana_id) && !app.flagged(&bob_id));

    // Seen by the one whose name was taken...
    bob.set_profile(FAKE_ANA, None).await.unwrap();
    let about = app
        .after(&ana, "Bob's new name", called(&bob_id, FAKE_ANA))
        .await;
    assert_eq!(about, set(&[&ana_id, &bob_id]));
    assert!(app.flagged(&ana_id) && app.flagged(&bob_id));

    bob.set_profile("Bob", None).await.unwrap();
    let about = app
        .after(&ana, "Bob's old name", called(&bob_id, "Bob"))
        .await;
    assert_eq!(about, set(&[&ana_id, &bob_id]));
    assert!(!app.flagged(&ana_id) && !app.flagged(&bob_id));

    // ...and by the one who takes it.
    let mut app = App::open(&ana).await;
    ana.set_profile("B\u{043E}b", None).await.unwrap();
    let about = app
        .after(&ana, "Ana's new name", called(&ana_id, "B\u{043E}b"))
        .await;
    assert_eq!(about, set(&[&ana_id, &bob_id]));
    assert!(app.flagged(&ana_id) && app.flagged(&bob_id));

    bob.close().await;
    ana.close().await;
    pack.host.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_ban_clears_the_one_who_is_left() {
    let pack = Pack::new().await;
    let (_dir, bob) = pack.joins("Bob").await;
    let (_dir2, twin) = pack.joins("B\u{043E}b").await;
    let (bob_id, twin_id) = (id_of(&bob).await, id_of(&twin).await);
    let target = parse_hash(&twin_id).unwrap();
    let mut app = App::open(&bob).await;
    app.after(&bob, "the twin joining", called(&twin_id, "B\u{043E}b"))
        .await;
    assert!(app.flagged(&bob_id) && app.flagged(&twin_id));

    pack.owner_signs(Body::Ban(Ban {
        target,
        reason: None,
    }))
    .await;
    let about = app
        .after(&bob, "the ban", |all| {
            all.iter().any(|m| m.person.id == bob_id && !m.lookalike)
        })
        .await;
    assert_eq!(about, set(&[&bob_id, &twin_id]));
    assert!(!app.flagged(&bob_id));
    assert!(
        app.flagged(&twin_id),
        "their old messages still look like Bob's"
    );

    // Lifting the ban doesn't make them a member again, so Bob stays
    // clear, and nothing is said about him.
    pack.owner_signs(Body::Unban(Unban { target })).await;
    let about = app
        .after(&bob, "the ban being lifted", |all| {
            all.iter().all(|m| m.person.id != twin_id)
        })
        .await;
    assert_eq!(about, set(&[&twin_id]));

    // Someone who left is told apart from whoever has the name now.
    bob.set_profile("Robert", None).await.unwrap();
    let about = app
        .after(&bob, "Bob's new name", called(&bob_id, "Robert"))
        .await;
    assert_eq!(about, set(&[&bob_id, &twin_id]));
    assert!(!app.flagged(&bob_id) && !app.flagged(&twin_id));

    twin.close().await;
    bob.close().await;
    pack.host.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_unrelated_change_says_nothing_about_anyone_else() {
    let pack = Pack::new().await;
    let ana = pack.owner().await;
    let (_dir, bob) = pack.joins(FAKE_ANA).await;
    let (_dir2, carl) = pack.joins("Carl").await;
    let (ana_id, bob_id, carl_id) = (id_of(&ana).await, id_of(&bob).await, id_of(&carl).await);
    let mut app = App::open(&ana).await;
    app.after(&ana, "Bob joining", called(&bob_id, FAKE_ANA))
        .await;
    app.after(&ana, "Carl joining", called(&carl_id, "Carl"))
        .await;
    assert!(app.flagged(&ana_id) && app.flagged(&bob_id) && !app.flagged(&carl_id));

    // Another name, with a flagged pair about.
    carl.set_profile("Carlo", None).await.unwrap();
    let about = app
        .after(&ana, "Carl's new name", called(&carl_id, "Carlo"))
        .await;
    assert_eq!(about, set(&[&carl_id]));

    // One of the pair changes their picture, and stays flagged.
    bob.set_profile(FAKE_ANA, Some("hue:3")).await.unwrap();
    let about = app
        .after(&ana, "Bob's picture", |all| {
            all.iter()
                .any(|m| m.person.id == bob_id && m.avatar.as_deref() == Some("hue:3"))
        })
        .await;
    assert_eq!(about, set(&[&bob_id]));

    // A topic is in the same log, but isn't about anybody.
    ana.set_topic("general", "Say hi").await.unwrap();
    let about = app.after(&ana, "the topic", |_| true).await;
    assert_eq!(about, set(&[]));

    carl.close().await;
    bob.close().await;
    ana.close().await;
    pack.host.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_check_or_a_nickname_is_told_about_everyone_it_concerns() {
    let pack = Pack::new().await;
    let ana = pack.owner().await;
    let (_dir, bob) = pack.joins("Bob").await;
    let (_dir2, eve) = pack.joins("B\u{043E}b").await;
    let (bob_id, eve_id) = (id_of(&bob).await, id_of(&eve).await);
    let mut app = App::open(&ana).await;
    app.after(&ana, "both joining", |all| {
        all.iter().filter(|m| m.lookalike).count() == 2
    })
    .await;
    assert!(app.members[&eve_id].caution.is_none(), "just two Bobs");

    // Checking Bob says something about Eve.
    let m = ana.set_check(&bob_id, Some(true)).await.unwrap();
    assert!(m.check.is_some_and(|c| c.matched && c.ts > 0) && m.caution.is_none());
    let about = app.after(&ana, "the check", |_| true).await;
    assert_eq!(about, set(&[&bob_id, &eve_id]));
    let caution = app.members[&eve_id].caution.clone().unwrap();
    assert_eq!(caution.kind, CautionKind::LikeChecked);
    assert_eq!(caution.name.as_deref(), Some("Bob"));
    assert!(app.members[&eve_id].check.is_none());

    // Eve and Bob hear nothing of it.
    for c in [&bob, &eve] {
        for m in c.members().await.unwrap() {
            let from_check = [CautionKind::LikeChecked, CautionKind::Differs];
            assert!(m.check.is_none(), "{m:?}");
            assert!(!m.caution.is_some_and(|c| from_check.contains(&c.kind)));
        }
    }

    // Your own name for her: you know who she is.
    ana.set_nickname(&eve_id, Some("Eve")).await.unwrap();
    app.after(&ana, "the nickname", |_| true).await;
    assert!(app.members[&eve_id].caution.is_none());
    ana.set_nickname(&eve_id, None).await.unwrap();
    app.after(&ana, "no nickname", |_| true).await;
    assert!(app.members[&eve_id].caution.is_some());

    // It's there after opening the app again, and undone it's gone.
    ana.close().await;
    let ana = pack.owner().await;
    let mut app = App::open(&ana).await;
    assert!(app.members[&bob_id].check.is_some_and(|c| c.matched));
    ana.set_check(&bob_id, None).await.unwrap();
    let about = app.after(&ana, "undoing it", |_| true).await;
    assert_eq!(about, set(&[&bob_id, &eve_id]));
    assert!(app.members[&eve_id].caution.is_none());

    eve.close().await;
    bob.close().await;
    ana.close().await;
    pack.host.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn joining_with_someones_name_flags_them() {
    let pack = Pack::new().await;
    let ana = pack.owner().await;
    let ana_id = id_of(&ana).await;
    let mut app = App::open(&ana).await;
    assert!(!app.flagged(&ana_id));

    let (_dir, bob) = pack.joins(FAKE_ANA).await;
    let bob_id = id_of(&bob).await;
    let about = app
        .after(&ana, "Bob joining", called(&bob_id, FAKE_ANA))
        .await;
    assert!(about.contains(&ana_id), "{about:?}");
    assert!(app.flagged(&ana_id) && app.flagged(&bob_id));

    bob.close().await;
    ana.close().await;
    pack.host.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_agent_given_someones_name_flags_them() {
    let pack = Pack::new().await;
    let (_dir, bob) = pack.joins("helper").await;
    let bob_id = id_of(&bob).await;
    let mut app = App::open(&bob).await;
    app.after(&bob, "Bob's own name", called(&bob_id, "helper"))
        .await;
    assert!(!app.flagged(&bob_id));

    // As `pooch agent add` does it: the agent joins, its owner certifies it.
    let me = pooch_store::paths::me_dir(pack.dir.path(), &pack.id);
    let link = pack.host.create_invite(7, None).await.unwrap();
    let who = JoinAs::Agent {
        name: "helper".into(),
        owner: identity_of(&me).unwrap(),
    };
    let mut agent = join(pack.dir.path(), &link, who, WAIT).await.unwrap();
    agent.wait_synced(WAIT).await.unwrap();
    let agent_id = agent.core.identity();
    let mut s = Session::open(&me, WAIT).await.unwrap();
    s.wait(WAIT, "the agent to join", |c| {
        c.store().membership().state().is_member(&agent_id)
    })
    .await
    .unwrap();
    let cert = s.core.certify_agent(agent_id, "helper").unwrap();
    s.wait_acked(cert, WAIT).await.unwrap();
    s.close().await;

    let agent_hex = agent_id.to_hex();
    let about = app
        .after(&bob, "the agent's name", |all| {
            all.iter()
                .any(|m| m.person.id == agent_hex && m.handle.contains("(helper)"))
        })
        .await;
    assert!(about.contains(&bob_id), "{about:?}");
    assert!(app.flagged(&bob_id));

    agent.close().await;
    bob.close().await;
    pack.host.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn flags_from_before_opening_are_remembered() {
    let pack = Pack::new().await;
    let ana = pack.owner().await;
    let ana_id = id_of(&ana).await;
    let (_dir, bob) = pack.joins(FAKE_ANA).await;
    let bob_id = id_of(&bob).await;
    let mut app = App::open(&ana).await;
    app.after(&ana, "Bob joining", called(&bob_id, FAKE_ANA))
        .await;
    ana.close().await;

    // Ana opens the app again: the first change she hears of clears a flag
    // set the last time.
    let ana = pack.owner().await;
    let mut app = App::open(&ana).await;
    assert!(app.flagged(&ana_id) && app.flagged(&bob_id));
    bob.set_profile("Bob", None).await.unwrap();
    let about = app
        .after(&ana, "Bob's new name", called(&bob_id, "Bob"))
        .await;
    assert_eq!(about, set(&[&ana_id, &bob_id]));
    assert!(!app.flagged(&ana_id) && !app.flagged(&bob_id));
    ana.close().await;

    // The change comes while her app is closed, and arrives as it starts:
    // the list and the events since opening still agree.
    bob.set_profile(FAKE_ANA, None).await.unwrap();
    tokio::time::sleep(Duration::from_millis(500)).await;
    let ana = pack.client.open_community(Some("pack")).await.unwrap();
    let mut app = App::open(&ana).await;
    app.after(&ana, "Bob's name from meanwhile", called(&bob_id, FAKE_ANA))
        .await;
    assert!(app.flagged(&ana_id) && app.flagged(&bob_id));

    bob.close().await;
    ana.close().await;
    pack.host.stop().await.unwrap();
}
