//! Files through the client API (spike 9), over real Iroh on localhost:
//! what an app does to attach, send, show, save and delete them, and how
//! the host changes the limits.

#![allow(clippy::unwrap_used)]

mod common;

use std::path::{Path, PathBuf};
use std::time::Duration;

use pooch_client::{
    Client, Community, Event, FileLimits, FileVersion, Host, MessageItem, MessageRef, NewCommunity,
    NewFile, NewMessage, OutboxStatus,
};

const WAIT: Duration = Duration::from_secs(30);
const MB: u64 = 1 << 20;

struct Pack {
    _dirs: (tempfile::TempDir, tempfile::TempDir),
    files: tempfile::TempDir,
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
        _dirs: (a, b),
        files: tempfile::tempdir().unwrap(),
        host,
        ana,
        bob,
    }
}

impl Pack {
    fn file(&self, name: &str, bytes: &[u8]) -> NewFile {
        let path = self.files.path().join(name);
        std::fs::write(&path, bytes).unwrap();
        NewFile {
            path,
            name: name.into(),
            ..Default::default()
        }
    }

    async fn stop(self) {
        self.ana.close().await;
        self.bob.close().await;
        self.host.stop().await.unwrap();
    }
}

fn png(w: u32, h: u32) -> Vec<u8> {
    let mut out = std::io::Cursor::new(Vec::new());
    image::RgbImage::from_fn(w, h, |x, y| image::Rgb([x as u8, y as u8, 70]))
        .write_to(&mut out, image::ImageFormat::Png)
        .unwrap();
    out.into_inner()
}

async fn send(c: &Community, text: &str, files: Vec<NewFile>) -> u64 {
    let msg = NewMessage {
        text: text.into(),
        ..Default::default()
    };
    c.post_files("general", msg, files).await.unwrap().item
}

async fn see(c: &Community, text: &str) -> MessageItem {
    for _ in 0..600 {
        let p = c.messages("general", None, 50).await.unwrap();
        if let Some(m) = p.messages.into_iter().find(|m| m.text == text) {
            return m;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("never saw {text}");
}

async fn save(c: &Community, m: &MessageRef, n: usize, to: &Path) -> PathBuf {
    c.save_file(m, n, to, |_| {}).await.unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn attach_send_show_save_and_delete() {
    let p = pack().await;
    let picture = png(900, 600);
    let data: Vec<u8> = (0..3_000_000u32).map(|i| (i * 7 % 251) as u8).collect();
    let cat = p.file("cat.png", &picture);
    let bill = p.file("bill.pdf", &[b"%PDF-1.7\n".as_slice(), &data].concat());

    // What the app shows before sending.
    let c = p.ana.check_file(&cat.path, "cat.png").await.unwrap();
    assert!(c.picture && c.cleanable && c.warning.is_none());
    assert!(image::load_from_memory(&c.preview.unwrap()).is_ok());
    let c = p.ana.check_file(&bill.path, "bill.pdf").await.unwrap();
    assert!(!c.picture && !c.cleanable && c.preview.is_none());
    assert!(c.warning.unwrap().contains("where it was taken"));
    let empty = p.file("empty.txt", b"");
    let e = p
        .ana
        .check_file(&empty.path, "empty.txt")
        .await
        .unwrap_err();
    assert_eq!(e.code, "file.empty", "{e:?}");

    let mut events = p.bob.subscribe();
    let cat = NewFile {
        alt: Some("a cat".into()),
        ..cat
    };
    let item = send(&p.ana, "look", vec![cat, bill.clone()]).await;
    // The originals can go as soon as it is queued.
    std::fs::remove_file(&bill.path).unwrap();
    let st = p.ana.wait_sent(item, WAIT).await.unwrap();
    assert!(matches!(st, OutboxStatus::Delivered { .. }), "{st:?}");

    let m = see(&p.bob, "look").await;
    assert_eq!(m.files.len(), 2);
    let (f, g) = (&m.files[0], &m.files[1]);
    assert_eq!((f.name.as_str(), f.picture), ("cat.png", true));
    assert_eq!(f.alt.as_deref(), Some("a cat"));
    assert_eq!(f.dims, Some((900, 600)));
    assert!(f.preview.is_some() && !f.here, "nothing comes by itself");
    assert_eq!((g.kind.as_str(), g.picture), ("PDF", false));
    let id = MessageRef::Id(m.id.clone());

    // Shown: the preview, then the picture. Never anything else.
    let small = p.bob.picture(&id, 0, FileVersion::Preview).await.unwrap();
    assert!(small.bytes.len() < picture.len() || small.mime == "image/jpeg");
    let full = p.bob.picture(&id, 0, FileVersion::Full).await.unwrap();
    assert_eq!(full.mime, "image/png");
    assert_eq!(
        image::load_from_memory(&full.bytes).unwrap(),
        image::load_from_memory(&picture).unwrap()
    );
    let e = p.bob.picture(&id, 1, FileVersion::Full).await.unwrap_err();
    assert_eq!(e.code, "file.not_a_picture", "{e:?}");

    // Saved, twice, without overwriting; the event stream told how far.
    let to = tempfile::tempdir().unwrap();
    let one = save(&p.bob, &id, 1, to.path()).await;
    let two = save(&p.bob, &id, 1, to.path()).await;
    assert_eq!(one.file_name().unwrap(), "bill.pdf");
    assert_ne!(one, two);
    let saved = std::fs::read(&one).unwrap();
    assert_eq!(saved, std::fs::read(&two).unwrap());
    assert_eq!(saved[9..], data);
    let mut done = false;
    while let Ok(e) = events.try_recv() {
        done |= matches!(e, Event::File { id, progress } if id == g.id && progress.complete);
    }
    assert!(done, "progress was reported");
    assert!(see(&p.bob, "look").await.files[1].here);

    // Deleted: gone for everyone.
    let q = p.ana.delete("general", id.clone()).await.unwrap();
    p.ana.wait_sent(q.item, WAIT).await.unwrap();
    for _ in 0..600 {
        if p.host.status().await.unwrap().files_used == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(p.host.status().await.unwrap().files_used, 0);
    let mut last = Ok(());
    for _ in 0..600 {
        last = p.bob.save_file(&id, 1, to.path(), |_| {}).await.map(|_| ());
        if last.is_err() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(last.is_err(), "bob's copy inside Pooch went too");
    p.stop().await;
}

/// Stopping a download is said at once, and saving again goes on with it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stopped_download_says_so_and_goes_on_later() {
    let p = pack().await;
    let data: Vec<u8> = (0..20_000_000u32).map(|i| (i % 249) as u8).collect();
    let big = p.file("big.bin", &data);
    let item = send(&p.ana, "big one", vec![big]).await;
    p.ana.wait_sent(item, WAIT).await.unwrap();
    let id = MessageRef::Id(see(&p.bob, "big one").await.id);

    let to = tempfile::tempdir().unwrap();
    let started = tokio::sync::Notify::new();
    let get = p.bob.save_file(&id, 0, to.path(), |f| {
        if f.done > 0 {
            started.notify_one();
        }
    });
    let stop = async {
        started.notified().await;
        p.bob.stop_file(&id, 0).await.unwrap();
        std::time::Instant::now()
    };
    let (got, at) = tokio::join!(get, stop);
    assert_eq!(got.unwrap_err().code, "file.stopped");
    assert!(at.elapsed() < Duration::from_secs(5), "{:?}", at.elapsed());
    assert_eq!(std::fs::read_dir(to.path()).unwrap().count(), 0);

    let saved = save(&p.bob, &id, 0, to.path()).await;
    assert!(std::fs::read(saved).unwrap() == data, "the bytes differ");
    p.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_host_changes_the_limits_and_offline_files_go_out_later() {
    let p = pack().await;
    let now = p.host.status().await.unwrap().file_limits;
    assert_eq!((now.max_file, now.max_total), (100 * MB, 10 * 1024 * MB));

    // Limits that make no sense are refused.
    let e = p
        .host
        .set_file_limits(FileLimits {
            max_file: 50 * MB,
            max_total: 10 * MB,
        })
        .await
        .unwrap_err();
    assert!(!e.message.is_empty());

    // Written offline, it waits with its file.
    p.bob.set_offline(true).await.unwrap();
    let small = p.file("notes.txt", b"from the train");
    let item = send(&p.bob, "later", vec![small]).await;
    let st = p.bob.wait_sent(item, Duration::ZERO).await.unwrap();
    assert!(matches!(st, OutboxStatus::Sending { .. }), "{st:?}");
    p.bob.set_offline(false).await.unwrap();
    let st = p.bob.wait_sent(item, WAIT).await.unwrap();
    assert!(matches!(st, OutboxStatus::Delivered { .. }), "{st:?}");
    let m = see(&p.ana, "later").await;
    let to = tempfile::tempdir().unwrap();
    let saved = save(&p.ana, &MessageRef::Id(m.id), 0, to.path()).await;
    assert_eq!(std::fs::read(saved).unwrap(), b"from the train");

    // A lower limit reaches members, who then hear it before sending.
    p.host
        .set_file_limits(FileLimits {
            max_file: MB,
            max_total: 5 * MB,
        })
        .await
        .unwrap();
    for _ in 0..600 {
        if p.bob.max_file().await.unwrap() == MB {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let big = p.file("big.bin", &vec![1; MB as usize + 1]);
    let e = p.bob.check_file(&big.path, "big.bin").await.unwrap_err();
    assert_eq!(e.code, "file.too_big", "{e:?}");
    assert!(e.message.contains("1 MB"), "{e:?}");
    let exact = p.file("exact.bin", &vec![1; MB as usize]);
    p.bob.check_file(&exact.path, "exact.bin").await.unwrap();

    // Eleven files in a message are one too many.
    let many = (0..11).map(|i| p.file(&format!("{i}.txt"), b"x")).collect();
    let e = p
        .bob
        .post_files("general", NewMessage::default(), many)
        .await
        .unwrap_err();
    assert_eq!(e.code, "file.too_many");
    p.stop().await;
}
