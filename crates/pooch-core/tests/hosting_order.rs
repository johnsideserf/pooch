//! The owner's app is an ordinary member of its own server, and it may be
//! up before that server is: real Iroh on localhost, with the
//! member first and the server later, and with the server stopped and
//! started while the member stays.
//!
//! The delays are short here so that the suite stays quick. For a longer
//! look: `POOCH_HOST_DELAYS=0,1,3,7,12,25,60 cargo test -p pooch-core
//! --test hosting_order -- --nocapture`.
#![allow(clippy::unwrap_used)]

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use pooch_core::member::AuthState;
use pooch_core::net::{HostStart, RunningHost, Session, start_host};
use pooch_core::profile::Settings;
use pooch_core::setup::{HostSetup, create_community};

/// A dial that is under way when the server comes up may take its 10 s to
/// fail, the next one follows 2 s later, and CI is slow.
const LONGEST: Duration = Duration::from_secs(40);

fn delays() -> Vec<u64> {
    let asked = std::env::var("POOCH_HOST_DELAYS").unwrap_or_else(|_| "0,3".into());
    asked.split(',').filter_map(|d| d.parse().ok()).collect()
}

fn community(data: &Path) -> (PathBuf, PathBuf) {
    let c = create_community(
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
    (c.host_dir, c.me_dir)
}

async fn host(dir: &Path) -> RunningHost {
    let opts = HostStart {
        port_mapping: Some(false),
        ..HostStart::default()
    };
    start_host(dir, opts).await.unwrap()
}

/// Lets the app run until its connection is (or isn't) up.
async fn until(app: &mut Session, up: bool, limit: Duration, what: &str) -> Duration {
    let start = Instant::now();
    while (*app.core.auth() == AuthState::Ready) != up {
        assert!(
            start.elapsed() < limit,
            "{what}: still {:?} after {:?}",
            app.core.auth(),
            start.elapsed()
        );
        app.turn().await.unwrap();
    }
    start.elapsed()
}

async fn idle(app: &mut Session, d: Duration) {
    let end = Instant::now() + d;
    while Instant::now() < end {
        app.turn().await.unwrap();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_app_that_was_first_connects_when_its_server_comes_up() {
    for secs in delays() {
        let data = tempfile::tempdir().unwrap();
        let (host_dir, me_dir) = community(data.path());
        let mut app = Session::start(&me_dir).await.unwrap();
        idle(&mut app, Duration::from_secs(secs)).await;
        let running = host(&host_dir).await;
        let took = until(&mut app, true, LONGEST, "the server came up later").await;
        eprintln!("SERVER {secs} s AFTER THE APP: connected {took:?} after it was up");
        app.close().await;
        running.stop().await.unwrap();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_app_connects_again_when_its_server_stops_and_starts() {
    let data = tempfile::tempdir().unwrap();
    let (host_dir, me_dir) = community(data.path());
    let mut running = host(&host_dir).await;
    let mut app = Session::start(&me_dir).await.unwrap();
    until(&mut app, true, LONGEST, "the first time").await;
    for secs in delays() {
        running.stop().await.unwrap();
        until(&mut app, false, LONGEST, "the server stopped").await;
        idle(&mut app, Duration::from_secs(secs)).await;
        running = host(&host_dir).await;
        let took = until(&mut app, true, LONGEST, "the server is back").await;
        eprintln!("SERVER AWAY FOR {secs} s: connected {took:?} after it was up");
    }
    app.close().await;
    running.stop().await.unwrap();
}

/// The ports are chosen when the community is made, and members know them
/// from then on. If another program has one just when hosting starts, the
/// server waits for it a while.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_server_waits_for_a_port_that_is_taken() {
    let data = tempfile::tempdir().unwrap();
    let (host_dir, _) = community(data.path());
    let cfg = std::fs::read(host_dir.join("profile.json")).unwrap();
    let cfg: serde_json::Value = serde_json::from_slice(&cfg).unwrap();
    let at = |name: &str| {
        let port = cfg["host"][name].as_u64().unwrap();
        (std::net::Ipv4Addr::LOCALHOST, u16::try_from(port).unwrap())
    };
    let tcp = std::net::TcpListener::bind(at("relay_port")).unwrap();
    let udp = std::net::UdpSocket::bind(at("quic_port")).unwrap();
    let others = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(1)).await;
        drop(tcp);
        tokio::time::sleep(Duration::from_secs(1)).await;
        drop(udp);
    });
    let running = host(&host_dir).await;
    assert!(others.is_finished());
    running.stop().await.unwrap();
}
