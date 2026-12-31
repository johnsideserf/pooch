//! Search and kept files through the client API (spike 11), over real Iroh
//! on localhost: what an app does.

#![allow(clippy::unwrap_used)]

mod common;

use std::time::Duration;

use pooch_client::{
    Client, Community, ConnectionStatus, FileVersion, Host, MessageRef, NewCommunity, NewFile,
    NewMessage, SearchPage, SearchQuery,
};

const WAIT: Duration = Duration::from_secs(30);

struct Pack {
    dirs: (tempfile::TempDir, tempfile::TempDir),
    host: Host,
    ana: Community,
    bob: Community,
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
    Pack {
        dirs: (a, b),
        host,
        ana,
        bob,
    }
}

fn typed(text: &str) -> SearchQuery {
    SearchQuery {
        text: text.into(),
        limit: 10,
        ..SearchQuery::default()
    }
}

fn texts(p: &SearchPage) -> Vec<String> {
    p.hits
        .iter()
        .map(|h| h.text.iter().map(|p| p.text.as_str()).collect())
        .collect()
}

async fn say(c: &Community, text: &str) {
    let q = c.send("general", text, None).await.unwrap();
    c.wait_sent(q.item, WAIT).await.unwrap();
}

/// Searches until there are `n` results (messages may be on their way).
async fn until(c: &Community, q: &SearchQuery, n: usize) -> SearchPage {
    for _ in 0..600 {
        let p = c.search(q).await.unwrap();
        if p.found == n {
            return p;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("{q:?} never found {n}: {:?}", c.search(q).await.unwrap());
}

#[tokio::test(flavor = "multi_thread")]
async fn search_page_by_page_then_go_to_an_old_message() {
    let p = pack().await;
    for i in 0..60 {
        p.ana
            .send("general", &format!("note {i:02}"), None)
            .await
            .unwrap();
    }
    let mut q = typed("note from:ana in:#general");
    let mut page = until(&p.bob, &q, 60).await;
    let of = |p: &SearchPage| -> Vec<(u64, String)> {
        p.hits.iter().map(|h| h.ts).zip(texts(p)).collect()
    };
    let mut all = of(&page);
    assert!(page.searched && page.hits[0].channel.label == "#general");
    assert_eq!(page.filters.len(), 2);
    while let Some(next) = page.next.take() {
        q.before = Some(next);
        page = p.bob.search(&q).await.unwrap();
        all.extend(of(&page));
    }
    // By time. Two that were written in the same millisecond may come either
    // way round.
    assert!(all.is_sorted_by(|a, b| a.0 >= b.0), "{all:?}");
    all.sort_by(|a, b| b.cmp(a));
    let all: Vec<String> = all.into_iter().map(|(_, text)| text).collect();
    let want: Vec<String> = (0..60).rev().map(|i| format!("note {i:02}")).collect();
    assert_eq!(all, want);

    // To an old one, in its place, and on from there both ways.
    let hit = p.bob.search(&typed("\"note 20\"")).await.unwrap().hits;
    let (channel, id) = (hit[0].channel.id.clone(), hit[0].id.clone());
    let around = p.bob.messages_around(&channel, &id, 10).await.unwrap();
    let names: Vec<&str> = around.messages.iter().map(|m| m.text.as_str()).collect();
    assert_eq!(names.len(), 10);
    assert_eq!((names[0], names[5]), ("note 15", "note 20"));
    assert!(around.more_before && around.more_after && around.pending.is_empty());
    let last = &around.messages[9].id;
    let after = p.bob.messages_after(&channel, last, 100).await.unwrap();
    assert_eq!(after.messages.len(), 35);
    assert_eq!(after.messages[0].text, "note 25");
    assert!(!after.more_after);
    let first = &around.messages[0].id;
    let before = p.bob.messages(&channel, Some(first), 5).await.unwrap();
    assert_eq!(before.messages[4].text, "note 14");
    assert!(before.more_after);
    let newest = &after.messages[34].id;
    let end = p.bob.messages_around(&channel, newest, 10).await.unwrap();
    assert_eq!(end.messages.len(), 10);
    assert!(!end.more_after);
    let e = p.bob.messages_around(&channel, "ff00", 10).await;
    assert_eq!(e.unwrap_err().code, "not_found");
    p.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn filters_that_arent_clear_say_who_they_could_mean() {
    let p = pack().await;
    p.bob.set_profile("Аna", None).await.unwrap(); // a Cyrillic А
    say(&p.ana, "hello from the real one").await;
    let mut q = typed("hello from:ana");
    let mut page = p.bob.search(&q).await.unwrap();
    for _ in 0..200 {
        if page.filters[0].people.len() == 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        page = p.bob.search(&q).await.unwrap();
    }
    assert!(!page.searched && !page.filters[0].clear && page.hits.is_empty());
    let people = &page.filters[0].people;
    assert_eq!(people.len(), 2);
    assert_ne!(people[0].badge, people[1].badge);
    // Choosing one: its ID, and the text without the filter.
    let ana = p.ana.me().await.unwrap().person.id;
    q.text = page.filters[0].rest.clone();
    assert_eq!(q.text, "hello");
    q.from = vec![ana];
    let page = until(&p.bob, &q, 1).await;
    assert!(page.searched);
    // A name instead of an ID is read like a typed one.
    q.from = vec!["ana".into()];
    assert!(!p.bob.search(&q).await.unwrap().searched);
    // Nothing to look for isn't "nothing found".
    assert!(!p.bob.search(&typed("  ")).await.unwrap().searched);
    p.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn opened_offline_it_searches_and_nobody_is_contacted() {
    let p = pack().await;
    say(&p.ana, "kept on bob's laptop").await;
    until(&p.bob, &typed("laptop"), 1).await;
    let me = p.bob.me().await.unwrap().person.id;
    p.bob.close().await;
    for _ in 0..200 {
        if !p.host.status().await.unwrap().online.contains(&me) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let client = Client::open(Some(p.dirs.1.path())).unwrap();
    let bob = client.open_offline(None).await.unwrap();
    for _ in 0..20 {
        assert_eq!(bob.search(&typed("laptop")).await.unwrap().found, 1);
        tokio::time::sleep(Duration::from_millis(100)).await;
        let status = p.host.status().await.unwrap();
        assert!(!status.online.contains(&me));
    }
    assert_eq!(
        bob.connection().await.unwrap(),
        ConnectionStatus::WorkingOffline
    );
    bob.close().await;
    p.ana.close().await;
    p.host.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn cleared_files_are_downloaded_again() {
    let p = pack().await;
    let path = p.dirs.0.path().join("cake.txt");
    std::fs::write(&path, b"flour, eggs").unwrap();
    let file = NewFile {
        path,
        name: "cake recipe.txt".into(),
        ..NewFile::default()
    };
    let msg = NewMessage {
        text: "as promised".into(),
        ..NewMessage::default()
    };
    p.ana.post_files("general", msg, vec![file]).await.unwrap();
    let page = until(&p.bob, &typed("recipe has:file"), 1).await;
    let hit = &page.hits[0];
    assert!(hit.files[0].iter().any(|p| p.hit && p.text == "recipe"));
    let (message, to) = (MessageRef::Id(hit.id.clone()), p.dirs.1.path().join("out"));
    std::fs::create_dir(&to).unwrap();
    for _ in 0..2 {
        let saved = p.bob.save_file(&message, 0, &to, |_| {}).await.unwrap();
        assert_eq!(std::fs::read(saved).unwrap(), b"flour, eggs");
        assert!(p.bob.kept_files().await.unwrap().used > 0);
        assert_eq!(p.bob.clear_files().await.unwrap().used, 0);
    }
    // Not a word about it having been deleted.
    let progress = p.bob.fetch_file(&message, 0, FileVersion::Full).await;
    assert_eq!(progress.unwrap().failed, None);
    let kept = p.bob.set_kept_limit(500 << 20).await.unwrap();
    assert_eq!(kept.limit, 500 << 20);
    assert!(p.bob.set_kept_limit(5).await.is_err());
    p.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn chat_goes_on_during_a_search() {
    let p = pack().await;
    for i in 0..300 {
        p.bob
            .send("general", &format!("line {i}"), None)
            .await
            .unwrap();
    }
    let all = typed("line");
    let search = async {
        for _ in 0..50 {
            p.bob.search(&all).await.unwrap();
        }
    };
    let chat = async {
        for i in 0..10 {
            p.bob
                .send("general", &format!("chat {i}"), None)
                .await
                .unwrap();
        }
    };
    let both = async { tokio::join!(search, chat) };
    tokio::time::timeout(Duration::from_secs(120), both)
        .await
        .unwrap();
    until(&p.bob, &typed("chat"), 10).await;
    p.stop().await;
}

impl Pack {
    async fn stop(self) {
        self.ana.close().await;
        self.bob.close().await;
        self.host.stop().await.unwrap();
    }
}
