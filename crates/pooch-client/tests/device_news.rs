//! Spike 16 through the client API, over real Iroh on localhost: an app
//! that is open hears at once that another device of its person added one,
//! once, and the answer holds.

#![allow(clippy::unwrap_used)]

use std::path::Path;
use std::time::{Duration, Instant};

use pooch_client::{Client, DeviceChange, Event, NewCommunity};
use pooch_core::device::{device_add, device_link};
use tokio::sync::broadcast::error::{RecvError, TryRecvError};

const WAIT: Duration = Duration::from_secs(60);

/// Links the data folder `new` from the one at `old`.
async fn link(old: &Path, new: &Path, name: &str) {
    let (tx, rx) = tokio::sync::oneshot::channel();
    let old = old.to_path_buf();
    let adder = tokio::spawn(async move {
        let show = move |shown: &pooch_core::device::ShownCode| {
            let _ = tx.send(shown.code.clone());
        };
        device_add(&old, WAIT, show, |_, _| true).await
    });
    let code = rx.await.unwrap();
    device_link(new, &code, name, |_| {}, WAIT).await.unwrap();
    adder.await.unwrap().unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_open_app_hears_once_that_a_device_was_added() {
    let dir = tempfile::tempdir().unwrap();
    let [laptop, phone, tablet] = ["laptop", "phone", "tablet"].map(|d| dir.path().join(d));
    let client = Client::open(Some(&laptop)).unwrap();
    let new = NewCommunity {
        name: "pack".into(),
        history_for_new_members: true,
        retention_days: None,
        local_only: true,
        your_name: Some("Ana".into()),
    };
    client.create_community(&new).unwrap();
    let host = client.start_host(None).await.unwrap();
    link(&laptop, &phone, "phone").await;

    let c = client.open_community(None).await.unwrap();
    let mut events = c.subscribe();
    assert!(c.wait_online(WAIT).await.unwrap());
    assert_eq!(c.device_news().await.unwrap().total(), 0, "its own doing");
    link(&phone, &tablet, "tablet").await;

    let until = Instant::now() + WAIT;
    let news = loop {
        let left = until.saturating_duration_since(Instant::now());
        match tokio::time::timeout(left, events.recv()).await.unwrap() {
            Ok(Event::DeviceNews { news }) => break news,
            Ok(_) | Err(RecvError::Lagged(_)) => {}
            Err(e) => panic!("{e}"),
        }
    };
    let devices = c.my_devices().await.unwrap();
    assert_eq!(devices.len(), 3);
    assert_eq!((news.added, news.total(), news.items.len()), (1, 1, 1));
    let item = &news.items[0];
    assert_eq!(item.what, DeviceChange::Added);
    assert_eq!(item.device.id, devices[2].id);
    assert!(item.device.yours && !item.device.this_one && !item.again);
    let by = item.added_by.as_ref().unwrap();
    // The laptop linked the phone, so it knows its name; the tablet's is
    // only known to the phone.
    assert_eq!(
        (&by.id, by.name.as_deref()),
        (&devices[1].id, Some("phone"))
    );
    assert_eq!(item.device.name, None);
    assert!(devices[2].new && !devices[1].new);

    let left = c.answer_device_news(news.until).await.unwrap();
    assert_eq!(left.total(), 0);
    assert!(!c.my_devices().await.unwrap()[2].new);
    c.close().await;
    // Not a second time, neither now nor at the next start.
    loop {
        match events.try_recv() {
            Ok(Event::DeviceNews { .. }) => panic!("told twice"),
            Ok(_) | Err(TryRecvError::Lagged(_)) => {}
            Err(_) => break,
        }
    }
    let c = client.open_community(None).await.unwrap();
    assert!(c.wait_online(WAIT).await.unwrap());
    assert_eq!(c.device_news().await.unwrap().total(), 0);
    c.close().await;
    host.stop().await.unwrap();
}
