//! End-to-end over real Iroh and the community's own relay, on localhost:
//! the timed join (link → first readable message) and device add (happy
//! path, wrong code). Every node has its own data directory and store;
//! they run as tasks in one process.

#![allow(clippy::unwrap_used)]

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use pooch_core::device::{device_add, device_link};
use pooch_core::net::{HostStart, JoinAs, RunningHost, Session, identity_of, join, start_host};
use pooch_core::profile::Settings;
use pooch_core::setup::{HostSetup, create_community, pick_community};
use pooch_store::paths;
use tokio::sync::oneshot;

const WAIT: Duration = Duration::from_secs(30);

async fn local_host(data: &Path) -> (RunningHost, PathBuf) {
    let created = create_community(
        data,
        &HostSetup {
            name: "pack".into(),
            settings: Settings::default(),
            bind_ip: std::net::Ipv4Addr::LOCALHOST.into(),
            relay_port: 0,
            quic_port: 0,
            port_mapping: false,
            backup_relay: None,
            device_name: "laptop".into(),
            owner_name: None,
        },
    )
    .unwrap();
    // Nobody can be invited before the owner has saved a recovery code.
    let code = created.code_to_save().unwrap().text();
    let answers = [0, 1].map(|n| (n, code.group(n)));
    created.code_saved(&answers).unwrap();
    let host = start_host(
        &created.host_dir,
        HostStart {
            port_mapping: Some(false),
            ..HostStart::default()
        },
    )
    .await
    .unwrap();
    (host, created.me_dir)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn timed_join_from_link_to_first_readable_message() {
    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();
    let (host, _me) = local_host(a.path()).await;

    let start = Instant::now();
    let mut s = join(
        b.path(),
        &host.link,
        JoinAs::Person {
            device_name: "b's laptop".into(),
        },
        WAIT,
    )
    .await
    .unwrap();
    s.wait(WAIT, "the first message", |c| {
        c.channel("general")
            .ok()
            .and_then(|g| c.view(&g))
            .is_some_and(|v| !v.messages.is_empty())
    })
    .await
    .unwrap();
    let took = start.elapsed();
    eprintln!(
        "TIMED JOIN: link to first readable message in {:.3} s",
        took.as_secs_f64()
    );
    assert!(took < Duration::from_secs(30), "took {took:?}");
    let g = s.core.channel("general").unwrap();
    assert_eq!(
        s.core.view(&g).unwrap().messages[0].text,
        "Welcome to pack!"
    );
    s.close().await;
    host.stop().await.unwrap();
}

/// Changes the last character of a short code: the same relay and
/// nameplate, a different password.
fn wrong_code(code: &str) -> String {
    let mut chars: Vec<char> = code.chars().collect();
    let last = chars.len() - 1;
    chars[last] = if chars[last] == '7' { '8' } else { '7' };
    chars.into_iter().collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn device_add_over_iroh_then_a_wrong_code_is_refused() {
    let a = tempfile::tempdir().unwrap();
    let phone = tempfile::tempdir().unwrap();
    let (host, me) = local_host(a.path()).await;
    let owner = identity_of(&me).unwrap();

    // Happy path.
    let (tx, rx) = oneshot::channel();
    let (old_tx, old_rx) = oneshot::channel();
    let data_a = a.path().to_path_buf();
    let adder = tokio::spawn(async move {
        device_add(
            &data_a,
            Duration::from_secs(60),
            move |shown| {
                assert!(shown.short, "a local IPv4 relay fits a short code");
                let _ = tx.send(shown.code.clone());
            },
            move |name, emoji| {
                assert_eq!(name, "phone");
                let _ = old_tx.send(emoji.to_string());
                true
            },
        )
        .await
    });
    let code = rx.await.unwrap();
    let (etx, erx) = oneshot::channel();
    let linked = device_link(
        phone.path(),
        &code,
        "phone",
        move |emoji| {
            let _ = etx.send(emoji.to_string());
        },
        Duration::from_secs(60),
    )
    .await
    .unwrap();
    let added = adder.await.unwrap().unwrap();
    assert_eq!(added.communities.len(), 1);
    assert_eq!(linked.communities.len(), 1);
    let new_screen = erx.await.unwrap();
    let old_screen = old_rx.await.unwrap();
    assert_eq!(new_screen, old_screen, "both screens show the same emoji");
    assert_eq!(new_screen.split("   ").count(), 6, "{new_screen}");

    // The phone is the same person and can post.
    let hex = pick_community(phone.path(), None).unwrap();
    let mut s = Session::open(&paths::me_dir(phone.path(), &hex), WAIT)
        .await
        .unwrap();
    s.wait_synced(WAIT).await.unwrap();
    assert_eq!(s.core.identity(), owner);
    let g = s.core.channel("general").unwrap();
    // Spike 4: the phone is its own MLS leaf; it published a key package
    // after signing in and waits to be added before it can seal.
    s.wait_can_post(g, WAIT).await.unwrap();
    let id = s.core.say(g, "from my phone").unwrap();
    s.wait_acked(id, WAIT).await.unwrap();
    s.close().await;

    // Wrong code: refused, and nothing is added.
    let before = host.status().await.unwrap().entries;
    let (tx, rx) = oneshot::channel();
    let data_a = a.path().to_path_buf();
    let adder = tokio::spawn(async move {
        device_add(
            &data_a,
            Duration::from_secs(20),
            move |shown| {
                let _ = tx.send(shown.code.clone());
            },
            |_, _| panic!("a wrong code must never reach the emoji check"),
        )
        .await
    });
    let code = rx.await.unwrap();
    let other = tempfile::tempdir().unwrap();
    let e = device_link(
        other.path(),
        &wrong_code(&code),
        "tablet",
        |_| panic!("a wrong code must never show emoji"),
        Duration::from_secs(20),
    )
    .await
    .unwrap_err();
    assert!(e.to_string().contains("code didn't match"), "{e}");
    let e2 = adder.await.unwrap().unwrap_err();
    assert!(e2.to_string().contains("code didn't match"), "{e2}");
    assert_eq!(host.status().await.unwrap().entries, before);
    assert!(!paths::me_dir(other.path(), &hex).exists());
    host.stop().await.unwrap();
}
