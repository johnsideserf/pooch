//! The host's address changes: who finds it again, and how. Over real Iroh
//! on this computer, with 127.0.0.2 and 127.0.0.3 as the host's addresses
//! on its network. (A Mac answers at 127.0.0.1 only.)
#![cfg(not(target_os = "macos"))]
#![allow(clippy::unwrap_used)]

use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use pooch_core::CoreError;
use pooch_core::member::AuthState;
use pooch_core::net::{HostStart, JoinAs, RunningHost, Session, join, start_host};
use pooch_core::places::Place;
use pooch_core::profile::{ProfileConfig, Settings, read_config};
use pooch_core::reach::Case;
use pooch_core::setup::{HostSetup, create_community};
use pooch_invite::{Invite, TransportDial};
use pooch_store::paths;
use tokio::sync::watch;

const WAIT: Duration = Duration::from_secs(45);
const FIRST: Ipv4Addr = Ipv4Addr::new(127, 0, 0, 2);
const SECOND: Ipv4Addr = Ipv4Addr::new(127, 0, 0, 3);

/// A host that isn't bound to this computer only, and its address.
async fn host(data: &Path) -> (RunningHost, watch::Sender<Ipv4Addr>) {
    let created = create_community(
        data,
        &HostSetup {
            name: "pack".into(),
            settings: Settings::default(),
            bind_ip: Ipv4Addr::UNSPECIFIED.into(),
            relay_port: 0,
            quic_port: 0,
            port_mapping: false,
            backup_relay: None,
            device_name: "laptop".into(),
            owner_name: None,
        },
    )
    .unwrap();
    let code = created.code_to_save().unwrap().text();
    let answers = [0, 1].map(|n| (n, code.group(n)));
    created.code_saved(&answers).unwrap();
    start(&created.host_dir).await
}

async fn start(dir: &Path) -> (RunningHost, watch::Sender<Ipv4Addr>) {
    let (at, lan) = watch::channel(FIRST);
    let opts = HostStart {
        lan: Some(lan),
        ..HostStart::default()
    };
    (start_host(dir, opts).await.unwrap(), at)
}

async fn enter(data: &Path, link: &str) -> Result<Session, CoreError> {
    let who = JoinAs::Person {
        device_name: "laptop".into(),
    };
    join(data, link, who, WAIT).await
}

fn profile(data: &Path, link: &str) -> PathBuf {
    let community = Invite::from_link(link).unwrap().community.to_hex();
    paths::me_dir(data, &community)
}

fn write(dir: &Path, cfg: &ProfileConfig) {
    std::fs::write(dir.join("profile.json"), serde_json::to_vec(cfg).unwrap()).unwrap();
}

/// Nobody is there.
fn nowhere() -> Place {
    Place {
        relays: vec!["http://127.0.0.9:9".into()],
        direct: vec!["127.0.0.9:9".into()],
    }
}

/// As if the member had been away while the host moved.
fn lose_the_host(dir: &Path) -> ProfileConfig {
    let mut cfg = read_config(dir).unwrap();
    cfg.server.relays = nowhere().relays;
    cfg.server.direct = nowhere().direct;
    cfg.earlier.clear();
    write(dir, &cfg);
    cfg
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn who_is_connected_learns_the_new_address_and_keeps_the_old_one() {
    let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (host, at) = host(a.path()).await;
    let dir = profile(b.path(), &host.link);
    let mut s = enter(b.path(), &host.link).await.unwrap();
    let first = s.core.profile().config.server.clone();
    assert!(first.direct[0].starts_with("127.0.0.2:"), "{first:?}");

    at.send(SECOND).unwrap();
    s.wait(WAIT, "the new address", |c| {
        let now = &c.profile().config.server;
        now.direct[0].starts_with("127.0.0.3:") && now.relays[0].starts_with("http://127.0.0.3:")
    })
    .await
    .unwrap();
    s.close().await;
    let cfg = read_config(&dir).unwrap();
    assert_eq!(cfg.server.endpoint, first.endpoint, "the same server");
    assert_eq!(cfg.earlier[0].direct, first.direct);
    // New links lead there too.
    let link = host.create_invite(60, None).await.unwrap();
    let invite = Invite::from_link(&link).unwrap();
    assert_eq!(invite.iroh().unwrap().direct[0].ip(), SECOND);

    // Back at the old address, and nobody was there to hear it.
    let mut lost = cfg.clone();
    lost.server.relays = nowhere().relays;
    lost.server.direct = nowhere().direct;
    write(&dir, &lost);
    let s = Session::open(&dir, WAIT).await.unwrap();
    s.close().await;
    host.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_new_link_brings_a_member_back_and_only_its_address_counts() {
    let (a, b, c) = (
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
    );
    let (host, _at) = host(a.path()).await;
    let dir = profile(b.path(), &host.link);
    let s = enter(b.path(), &host.link).await.unwrap();
    assert!(!s.was_in);
    let me = s.core.identity();
    s.close().await;
    let entries = host.status().await.unwrap().entries;

    lose_the_host(&dir);
    // It lets one person in, and that isn't this one.
    let once = host.create_invite(600, Some(1)).await.unwrap();
    let mut s = enter(b.path(), &once).await.unwrap();
    assert!(s.was_in);
    assert_eq!(s.core.identity(), me, "no second membership");
    s.wait_synced(WAIT).await.unwrap();
    assert_eq!(host.status().await.unwrap().entries, entries);
    let cfg = s.core.profile().config.clone();
    assert!(cfg.server.direct[0].starts_with("127.0.0.2:"));
    assert_eq!(cfg.on_trial, None);
    s.close().await;
    let other = enter(c.path(), &once).await.unwrap();
    assert_ne!(other.core.identity(), me);
    other.close().await;

    // Used up, and still good for the address.
    lose_the_host(&dir);
    let s = enter(b.path(), &once).await.unwrap();
    assert!(s.was_in);
    s.close().await;
    host.stop().await.unwrap();
}

/// The ports were opened in the router by hand. (127.0.0.4 stands for the
/// router's public address; nothing leaves this computer.)
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_entered_address_goes_into_links_and_to_connected_members() {
    let public = Ipv4Addr::new(127, 0, 0, 4);
    let (a, b, c) = (
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
    );
    let (host, _at) = host(a.path()).await;
    let mut s = enter(b.path(), &host.link).await.unwrap();

    host.set_public_address(Some(public)).await.unwrap();
    assert_eq!(host.reach.borrow().case, Case::Entered(public));
    s.wait(WAIT, "the entered address", |c| {
        let now = &c.profile().config.server;
        now.direct.iter().any(|d| d.starts_with("127.0.0.4:"))
            && now.relays[0].starts_with("http://127.0.0.4:")
            // And the one at home, for whoever is there.
            && now.direct.iter().any(|d| d.starts_with("127.0.0.2:"))
    })
    .await
    .unwrap();

    // Somebody outside has nothing but that address.
    let link = host.create_invite(600, None).await.unwrap();
    let mut i = Invite::from_link(&link).unwrap();
    for t in &mut i.transports {
        if let TransportDial::Iroh(d) = t {
            d.relays.retain(|r| r.contains("127.0.0.4"));
            d.direct.retain(|d| d.ip() == public);
            assert_eq!((d.relays.len(), d.direct.len()), (1, 1));
        }
    }
    enter(c.path(), &i.to_link()).await.unwrap().close().await;

    // It is kept for the next start, until it is taken out.
    let host_dir = host_dir(a.path());
    host.stop().await.unwrap();
    let (host, _at) = start(&host_dir).await;
    assert_eq!(host.reach.borrow().case, Case::Entered(public));
    host.set_public_address(None).await.unwrap();
    assert_eq!(host.reach.borrow().case, Case::LanOnly(Some(FIRST)));
    s.wait(WAIT, "the address at home only", |c| {
        c.profile().config.server.direct.len() == 1
    })
    .await
    .unwrap();
    s.close().await;
    host.stop().await.unwrap();
}

fn host_dir(data: &Path) -> PathBuf {
    let communities = std::fs::read_dir(data.join("communities")).unwrap();
    let all: Vec<_> = communities.map(|e| e.unwrap().path()).collect();
    assert_eq!(all.len(), 1);
    all[0].join("host")
}

/// An agent has a profile of its own, so it needs the link itself: `pooch
/// agent add` with the same name took the address, and then said that it had
/// failed.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_agent_gets_the_new_address_with_the_same_command() {
    let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (host, _at) = host(a.path()).await;
    let owner = enter(b.path(), &host.link).await.unwrap();
    let id = owner.core.identity();
    owner.close().await;
    let agent = || JoinAs::Agent {
        name: "scout".into(),
        owner: id,
    };
    let s = join(b.path(), &host.link, agent(), WAIT).await.unwrap();
    assert!(!s.was_in);
    // It is running: the person's own window can't help it.
    let busy = join(b.path(), &host.link, agent(), WAIT).await;
    let busy = busy.err().unwrap();
    let words = format!("{busy} {}", busy.action());
    assert!(
        words.contains("agent") && !words.contains("open Pooch"),
        "{words}"
    );
    s.close().await;
    let s = join(b.path(), &host.link, agent(), WAIT).await.unwrap();
    assert!(s.was_in);
    s.close().await;
    host.stop().await.unwrap();
}

/// What a [`forwarder`] passes on once a connection is open.
#[derive(Clone, Copy)]
enum Passes {
    /// Nothing more.
    Nothing,
    /// From the member everything, and from the server what is small. So the
    /// connection stays up, and the server's answer never comes. (Without
    /// the packets that come along with its repeated answer, all would be
    /// silent, and the connection would end by itself.)
    Small,
}

/// Passes on what comes, in both directions, as long as it belongs to the
/// opening of a connection (QUIC's long headers). So the server proves its
/// key through it. Then it depends.
async fn forwarder(to: std::net::SocketAddr, then: Passes) -> std::net::SocketAddr {
    let here = tokio::net::UdpSocket::bind("127.0.0.8:0").await.unwrap();
    let there = tokio::net::UdpSocket::bind("127.0.0.8:0").await.unwrap();
    let at = here.local_addr().unwrap();
    tokio::spawn(async move {
        let (mut a, mut b) = ([0; 4096], [0; 4096]);
        let mut from = None;
        loop {
            tokio::select! {
                Ok((n, who)) = here.recv_from(&mut a) => {
                    from = Some(who);
                    if a[0] & 0x80 != 0 || matches!(then, Passes::Small) {
                        let _ = there.send_to(&a[..n], to).await;
                    }
                }
                Ok((n, _)) = there.recv_from(&mut b) => {
                    let small = matches!(then, Passes::Small) && n <= 260;
                    if let (Some(who), true) = (from, b[0] & 0x80 != 0 || small) {
                        let _ = here.send_to(&b[..n], who).await;
                    }
                }
            }
        }
    });
    at
}

/// False links that kept a member out for good, some also after a start: one
/// with a relay that can't be read, and two to a [`forwarder`].
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn no_false_link_keeps_a_member_out() {
    let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (host, _at) = host(a.path()).await;
    let dir = profile(b.path(), &host.link);
    let mut s = enter(b.path(), &host.link).await.unwrap();
    s.wait(WAIT, "the server's own word", |c| {
        c.profile().config.server_said
    })
    .await
    .unwrap();
    s.close().await;
    let good = read_config(&dir).unwrap();
    let port = good.server.direct[0].parse().unwrap();
    let middle = forwarder(port, Passes::Nothing).await;
    let small = forwarder(port, Passes::Small).await;
    let false_link = |relays: &[String], direct| {
        let mut i = Invite::from_link(&host.link).unwrap();
        for t in &mut i.transports {
            if let TransportDial::Iroh(d) = t {
                (d.relays, d.direct) = (relays.to_vec(), vec![direct]);
            }
        }
        i.to_link()
    };
    let comes_back = async |link: String| {
        let began = std::time::Instant::now();
        let mut s = Session::start(&dir).await.unwrap();
        s.core.look_at(&link).unwrap();
        // (Silence ends a connection only after a while.)
        let limit = Duration::from_secs(100);
        s.wait(limit, "the known address", |c| {
            let cfg = &c.profile().config;
            *c.auth() == AuthState::Ready && cfg.on_trial.is_none()
        })
        .await
        .unwrap();
        s.close().await;
        assert_eq!(read_config(&dir).unwrap().server, good.server);
        began.elapsed()
    };
    let nobody = "127.0.0.9:9".parse().unwrap();
    comes_back(false_link(&["x".into()], nobody)).await;
    comes_back(false_link(&[], middle)).await;
    // How the answer is cut into packets differs, and sometimes it gets
    // through in small ones. That shows nothing, so again.
    // (On one computer iroh may also find the direct way by itself after a
    // while. So this alone can pass without the deadline, now and then.
    // `places_tests.rs` can't.)
    let mut held = false;
    for _ in 0..20 {
        held = comes_back(false_link(&[], small)).await > Duration::from_secs(25);
        if held {
            break;
        }
    }
    assert!(held, "this forwarder holds nobody up");
    host.stop().await.unwrap();
}

/// Anybody can write a link for a community whose name they know.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_false_link_leads_nowhere_and_costs_nothing() {
    let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (host, _at) = host(a.path()).await;
    let dir = profile(b.path(), &host.link);
    let mut s = enter(b.path(), &host.link).await.unwrap();
    s.wait(WAIT, "the server's own word", |c| {
        c.profile().config.server_said
    })
    .await
    .unwrap();
    s.close().await;
    let good = read_config(&dir).unwrap();
    let forged = |change: &dyn Fn(&mut pooch_invite::IrohDial)| {
        let mut i = Invite::from_link(&host.link).unwrap();
        for t in &mut i.transports {
            if let TransportDial::Iroh(d) = t {
                change(d);
            }
        }
        i.to_link()
    };

    // Another server, also at the right address: not even called.
    let other = forged(&|d| d.endpoint = pooch_transport_iroh::endpoint_id(&[9; 32]));
    let e = enter(b.path(), &other).await.unwrap_err();
    assert!(e.to_string().contains("a server Pooch doesn't know"), "{e}");
    assert_eq!(read_config(&dir).unwrap(), good);

    // The right server at a wrong address: found where it always was.
    let wrong = forged(&|d| {
        d.relays = nowhere().relays;
        d.direct = vec!["127.0.0.9:9".parse().unwrap()];
    });
    let mut s = enter(b.path(), &wrong).await.unwrap();
    s.wait_synced(WAIT).await.unwrap();
    s.close().await;
    let after = read_config(&dir).unwrap();
    assert_eq!(after.server, good.server);
    assert_eq!((after.earlier, after.on_trial), (good.earlier, None));
    host.stop().await.unwrap();
}
