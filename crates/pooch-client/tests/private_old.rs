//! Direct messages from before private conversations, and those with an
//! agent in them, when the switch goes on. (A file of its own: the switch
//! counts for the whole process.)

#![allow(clippy::unwrap_used)]

mod common;

use std::time::Duration;

use pooch_client::{ChannelKind, Client, Community, NewCommunity, OutboxStatus};
use pooch_core::net::{JoinAs, Session, identity_of, join};

const WAIT: Duration = Duration::from_secs(60);

async fn dms(c: &Community) -> Vec<(String, bool)> {
    let all = c.channels().await.unwrap().into_iter();
    let all = all.filter(|c| c.kind == ChannelKind::Dm);
    all.map(|c| (c.id, c.private.is_some())).collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn old_ones_go_and_those_with_an_agent_stay() {
    let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let oc = Client::open(Some(a.path())).unwrap();
    let info = oc
        .create_community(&NewCommunity {
            name: "pack".into(),
            history_for_new_members: true,
            retention_days: None,
            local_only: true,
            your_name: Some("Ana".into()),
        })
        .unwrap();
    common::save_code(&oc);
    let host = oc.start_host(None).await.unwrap();
    let me_dir = pooch_store::paths::me_dir(a.path(), &info.id);
    let link = host.create_invite(7, None).await.unwrap();
    let who = JoinAs::Agent {
        name: "helper".into(),
        owner: identity_of(&me_dir).unwrap(),
    };
    let mut agent = join(a.path(), &link, who, WAIT).await.unwrap();
    agent.wait_synced(WAIT).await.unwrap();
    let agent_id = agent.core.identity();
    {
        let mut s = Session::open(&me_dir, WAIT).await.unwrap();
        s.wait(WAIT, "the agent to join", |c| {
            c.store().membership().state().is_member(&agent_id)
        })
        .await
        .unwrap();
        let cert = s.core.certify_agent(agent_id, "helper").unwrap();
        s.wait_acked(cert, WAIT).await.unwrap();
        s.close().await;
    }
    let ana = oc.open_community(None).await.unwrap();
    assert!(ana.wait_caught_up(WAIT).await.unwrap());
    let bc = Client::open(Some(b.path())).unwrap();
    let bob = bc.join(&link, "laptop", Some("Bob")).await.unwrap();
    let bob_id = bob.me().await.unwrap().person.id;
    let end = std::time::Instant::now() + WAIT;
    while ana.members().await.unwrap().len() < 3 {
        assert!(std::time::Instant::now() < end, "Bob never came");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    // Today's way.
    let old = ana.open_dm(std::slice::from_ref(&bob_id)).await.unwrap();
    assert!(old.private.is_none());
    let said = ana.send(&old.id, "hi", None).await.unwrap();
    let st = ana.wait_sent(said.item, WAIT).await.unwrap();
    assert!(matches!(st, OutboxStatus::Delivered { .. }), "{st:?}");
    assert_eq!(dms(&ana).await, [(old.id.clone(), false)]);

    pooch_core::mail::switch::turn_on();
    assert!(dms(&ana).await.is_empty(), "nobody is shown two");
    assert!(ana.messages(&old.id, None, 9).await.is_err());
    let new = ana.open_dm(std::slice::from_ref(&bob_id)).await.unwrap();
    assert!(new.private.is_some() && new.id != old.id);
    // With an agent in it, everything stays as it was.
    let helper = agent_id.to_hex();
    let bot = ana.open_dm(std::slice::from_ref(&helper)).await.unwrap();
    assert!(bot.private.is_none());
    let three = ana.open_dm(&[bob_id, helper]).await.unwrap();
    assert!(three.private.is_none());
    let mut want = vec![(bot.id, false), (three.id, false), (new.id, true)];
    let mut all = dms(&ana).await;
    want.sort();
    all.sort();
    assert_eq!(all, want);

    agent.close().await;
    for c in [ana, bob] {
        c.close().await;
    }
    host.stop().await.unwrap();
}
