//! The host's router, which opens the ports by itself: what friends outside
//! know of it has to stay true, or be told again soon. With a stand-in
//! router, on this computer only.
#![allow(clippy::unwrap_used)]

#[path = "common/router.rs"]
mod router;

use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use pooch_core::net::{HostStart, RunningHost, start_host};
use pooch_core::profile::Settings;
use pooch_core::reach::Case;
use pooch_core::setup::{HostSetup, create_community};
use pooch_invite::{Invite, IrohDial, TransportDial};
use router::{Entry, FakeRouter};
use tokio::sync::watch;

const HOME: Ipv4Addr = Ipv4Addr::new(127, 0, 0, 1);

/// A community whose ports are open on this computer only.
fn community(data: &Path) -> PathBuf {
    let made = create_community(
        data,
        &HostSetup {
            name: "pack".into(),
            settings: Settings::default(),
            bind_ip: Ipv4Addr::UNSPECIFIED.into(),
            relay_port: 0,
            quic_port: 0,
            port_mapping: true,
            backup_relay: None,
            device_name: "laptop".into(),
            owner_name: None,
        },
    );
    let made = made.unwrap();
    let code = made.code_to_save().unwrap().text();
    made.code_saved(&[0, 1].map(|n| (n, code.group(n))))
        .unwrap();
    made.host_dir
}

async fn start(dir: &Path, r: &FakeRouter, lan: Option<watch::Receiver<Ipv4Addr>>) -> RunningHost {
    let lan = lan.unwrap_or_else(|| watch::channel(HOME).1);
    let opts = HostStart {
        lan: Some(lan),
        router: Some(r.stand_in()),
        ..HostStart::default()
    };
    start_host(dir, opts).await.unwrap()
}

/// Where a link made now leads.
async fn link(host: &RunningHost) -> IrohDial {
    let link = host.create_invite(600, None).await.unwrap();
    let i = Invite::from_link(&link).unwrap();
    i.transports
        .into_iter()
        .find_map(|t| match t {
            TransportDial::Iroh(d) => Some(d),
            _ => None,
        })
        .unwrap()
}

async fn until(what: &str, mut done: impl FnMut() -> bool) {
    for _ in 0..300 {
        if done() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("never: {what}");
}

/// Links had the old address for up to an hour.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_link_made_soon_after_the_providers_change_has_the_new_address() {
    let data = tempfile::tempdir().unwrap();
    let dir = community(data.path());
    let r = FakeRouter::new([81, 2, 3, 4]).await;
    let host = start(&dir, &r, None).await;
    let before = link(&host).await;
    assert!(before.relays[0].contains("81.2.3.4"), "{before:?}");
    r.now().address = [81, 9, 9, 9].into();
    until("the new address", || {
        host.reach.borrow().clone().invite_relays[0].contains("81.9.9.9")
    })
    .await;
    let after = link(&host).await;
    assert_eq!(after.direct[0].ip().to_string(), "81.9.9.9");
    // Only the address is new.
    assert_eq!(after.direct[0].port(), before.direct[0].port());
    host.stop().await.unwrap();
}

/// Each start had other public ports, so that friends outside needed a new
/// link every time.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_public_ports_are_the_same_at_each_start() {
    let data = tempfile::tempdir().unwrap();
    let dir = community(data.path());
    let r = FakeRouter::new([81, 2, 3, 4]).await;
    let host = start(&dir, &r, None).await;
    let first = link(&host).await;
    host.stop().await.unwrap();
    assert_eq!(r.now().open, [], "nothing stays open");
    // Also after another device took the port for a while, and we got others.
    let host = start(&dir, &r, None).await;
    assert_eq!(link(&host).await, first);
    host.stop().await.unwrap();
    let taken = first.direct[0].port();
    r.now().open.push(Entry {
        protocol: "UDP".into(),
        public: taken,
        client: "192.168.1.77".into(),
        inside: 1234,
        name: "a game".into(),
        lease: 0,
    });
    let host = start(&dir, &r, None).await;
    let second = link(&host).await;
    assert_ne!(second.direct[0].port(), taken);
    assert_eq!(second.relays, first.relays);
    host.stop().await.unwrap();
    assert_eq!(r.now().open.len(), 1, "the game's stays");
    r.now().open.clear();
    let host = start(&dir, &r, None).await;
    assert_eq!(link(&host).await, second, "friends heard these last");
    host.stop().await.unwrap();
}

/// From Wi-Fi to a cable: the same router, and this computer has another
/// address there. The old entries are in the way, and lead nowhere.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn another_address_at_home_keeps_the_public_ports() {
    let data = tempfile::tempdir().unwrap();
    let dir = community(data.path());
    let r = FakeRouter::new([81, 2, 3, 4]).await;
    let (lan, at) = watch::channel(HOME);
    let mut host = start(&dir, &r, Some(at)).await;
    let first = link(&host).await;
    while host.events.try_recv().is_ok() {}
    r.now().slow = Duration::from_millis(150);
    lan.send("127.0.0.2".parse().unwrap()).unwrap();
    until("the new address at home", || {
        let r = host.reach.borrow().clone();
        r.invite_direct
            .iter()
            .any(|d| d.ip().to_string() == "127.0.0.2")
    })
    .await;
    // Told once, with everything in it: not first that only people at home
    // can come in.
    assert!(matches!(
        host.reach.borrow().clone().case,
        Case::Mapped {
            relay_mapped: true,
            ..
        }
    ));
    let after = link(&host).await;
    assert_eq!(after.direct[0], first.direct[0]);
    assert_eq!(after.relays[0], first.relays[0]);
    assert!(r.now().open.iter().all(|e| e.client == "127.0.0.2"));
    let mut told = 0;
    while let Ok(e) = host.events.try_recv() {
        told += usize::from(matches!(e, pooch_core::host::HostEvent::Moved { .. }));
    }
    assert_eq!(told, 1);
    host.stop().await.unwrap();
}

/// As before, but the router lets nobody touch an entry of another address,
/// not even the one this computer had. It is in the way until its time is
/// over, and then friends find the ports they know again.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_known_ports_come_back_when_a_strict_router_frees_them() {
    let data = tempfile::tempdir().unwrap();
    let dir = community(data.path());
    let r = FakeRouter::new([81, 2, 3, 4]).await;
    r.now().only_for = Some("127.0.0.1".into());
    let (lan, at) = watch::channel(HOME);
    let host = start(&dir, &r, Some(at)).await;
    let first = link(&host).await;
    assert!(r.now().open.iter().all(|e| (1..=1200).contains(&e.lease)));
    r.now().only_for = Some("127.0.0.2".into());
    lan.send("127.0.0.2".parse().unwrap()).unwrap();
    until("other ports meanwhile", || {
        let now = host.reach.borrow().clone();
        matches!(now.case, Case::Mapped { .. }) && now.invite_direct[0] != first.direct[0]
    })
    .await;
    r.now().open.retain(|e| e.client == "127.0.0.2");
    until("the known ports", || {
        host.reach.borrow().invite_direct[0] == first.direct[0]
    })
    .await;
    assert_eq!(link(&host).await.relays[0], first.relays[0]);
    host.stop().await.unwrap();
}

/// The router still says where it is, and doesn't answer when it is asked
/// for the ports again. They are open all the same, until their time is
/// over.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn no_answer_to_a_renewal_closes_nothing() {
    let data = tempfile::tempdir().unwrap();
    let dir = community(data.path());
    let r = FakeRouter::new([81, 2, 3, 4]).await;
    let mut host = start(&dir, &r, None).await;
    let before = host.reach.borrow().clone();
    r.now().deaf_to = Some("AddPortMapping");
    let change = tokio::time::timeout(Duration::from_secs(12), host.reach.changed()).await;
    assert!(change.is_err(), "{:?}", host.reach.borrow());
    r.sleep(Duration::from_secs(20 * 60));
    until("the end of their time", || {
        host.reach.borrow().invite_relays != before.invite_relays
    })
    .await;
    r.now().deaf_to = None;
    until("the same ports", || {
        host.reach.borrow().invite_relays == before.invite_relays
    })
    .await;
    host.stop().await.unwrap();
}

/// The router closed the ports meanwhile, and nothing else is new.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn after_sleep_the_ports_are_asked_for_at_the_next_look() {
    let data = tempfile::tempdir().unwrap();
    let dir = community(data.path());
    let mut r = FakeRouter::new([81, 2, 3, 4]).await;
    r.every = Duration::from_secs(3);
    let host = start(&dir, &r, None).await;
    let ports = r.ports();
    assert!(ports.0.is_some() && ports.1.is_some());
    r.now().open.clear();
    r.sleep(Duration::from_secs(20 * 60));
    tokio::time::sleep(Duration::from_millis(4500)).await;
    assert_eq!(r.ports(), ports);
    host.stop().await.unwrap();
}

/// Hosting is switched off and on again, and the router is slow to say that
/// it closed something. What the last run still wants to close is open again
/// by then, for this one.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_last_run_closes_nothing_of_this_one() {
    let data = tempfile::tempdir().unwrap();
    let dir = community(data.path());
    let mut r = FakeRouter::new([81, 2, 3, 4]).await;
    // (So that nothing is asked for again in this test.)
    r.every = Duration::from_secs(60);
    let host = start(&dir, &r, None).await;
    let ports = r.ports();
    r.now().slow_to_close = Duration::from_secs(5);
    host.stop().await.unwrap();
    let host = start(&dir, &r, None).await;
    tokio::time::sleep(Duration::from_secs(8)).await;
    assert_eq!(r.ports(), ports);
    r.now().slow_to_close = Duration::ZERO;
    host.stop().await.unwrap();
}

/// As docs/linux.md says: each to the same port on this computer.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_was_opened_by_hand_stays_as_it_is() {
    let data = tempfile::tempdir().unwrap();
    let dir = community(data.path());
    let r = FakeRouter::new([81, 2, 3, 4]).await;
    let host = start(&dir, &r, None).await;
    let mut by_hand = r.now().open.clone();
    host.stop().await.unwrap();
    for e in &mut by_hand {
        (e.name, e.lease) = ("by hand".into(), 0);
    }
    r.now().open = by_hand.clone();
    let host = start(&dir, &r, None).await;
    assert!(matches!(
        host.reach.borrow().case,
        Case::Mapped {
            relay_mapped: true,
            ..
        }
    ));
    // (And after it was asked again.)
    tokio::time::sleep(Duration::from_secs(3)).await;
    host.stop().await.unwrap();
    assert_eq!(r.now().open, by_hand);
}

/// Our time was over, and the router gave the ports to somebody else.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn nothing_of_another_computer_is_closed() {
    let data = tempfile::tempdir().unwrap();
    let dir = community(data.path());
    let mut r = FakeRouter::new([81, 2, 3, 4]).await;
    r.every = Duration::from_secs(60);
    let host = start(&dir, &r, None).await;
    for e in &mut r.now().open {
        (e.name, e.client) = ("a game".into(), "192.168.1.77".into());
    }
    host.stop().await.unwrap();
    assert_eq!(r.now().open.len(), 2);
}

/// The ports that people know were taken for a while, and we had others.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_ports_in_between_are_given_back() {
    let data = tempfile::tempdir().unwrap();
    let dir = community(data.path());
    let r = FakeRouter::new([81, 2, 3, 4]).await;
    let host = start(&dir, &r, None).await;
    let first = r.ports();
    host.stop().await.unwrap();
    r.now().open.push(Entry {
        protocol: "UDP".into(),
        public: first.1.unwrap(),
        client: "192.168.1.77".into(),
        inside: 1234,
        name: "a game".into(),
        lease: 0,
    });
    let host = start(&dir, &r, None).await;
    assert_eq!(r.now().open.len(), 3);
    r.now().open.retain(|e| e.name != "a game");
    until("the known port", || r.ports().1 == first.1).await;
    until("one entry for each", || r.now().open.len() == 2).await;
    assert_eq!(r.ports(), first);
    host.stop().await.unwrap();
}

/// Any device at home can say that it is a router.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_gateway_counts_more_than_whoever_answers_first() {
    let data = tempfile::tempdir().unwrap();
    let dir = community(data.path());
    let (real, other) = (
        FakeRouter::new([81, 2, 3, 4]).await,
        FakeRouter::new([66, 6, 6, 6]).await,
    );
    let opts = || HostStart {
        lan: Some(watch::channel(HOME).1),
        router: Some(real.stand_in_beside(&other)),
        ..HostStart::default()
    };
    let host = start_host(&dir, opts()).await.unwrap();
    assert!(link(&host).await.relays[0].contains("81.2.3.4"));
    host.stop().await.unwrap();
    assert_eq!(other.now().open, []);
    // If the gateway doesn't do such things, another device may: a second
    // router, or a service on a computer.
    real.now().silent = true;
    let host = start_host(&dir, opts()).await.unwrap();
    assert!(link(&host).await.relays[0].contains("66.6.6.6"));
    host.stop().await.unwrap();
}

/// It answered at last, and refuses. "Your router gave no answer" isn't so
/// any more; and nobody hears of a change, because there is none.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_answer_that_changes_nothing_is_noticed() {
    let data = tempfile::tempdir().unwrap();
    let dir = community(data.path());
    let r = FakeRouter::new([81, 2, 3, 4]).await;
    {
        let mut now = r.now();
        (now.silent, now.refuses) = (true, true);
    }
    let mut host = start(&dir, &r, None).await;
    assert!(host.reach.borrow().router_silent());
    while host.events.try_recv().is_ok() {}
    r.now().silent = false;
    until("the answer", || !host.reach.borrow().router_silent()).await;
    while let Ok(e) = host.events.try_recv() {
        let moved = matches!(e, pooch_core::host::HostEvent::Moved { .. });
        assert!(!moved);
    }
    host.stop().await.unwrap();
}

/// It was switched off and on, and has forgotten everything.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_router_that_started_anew_is_asked_again() {
    let data = tempfile::tempdir().unwrap();
    let dir = community(data.path());
    let r = FakeRouter::new([81, 2, 3, 4]).await;
    let host = start(&dir, &r, None).await;
    let (ports, before) = (r.ports(), host.reach.borrow().clone());
    assert!(ports.0.is_some() && ports.1.is_some());
    r.now().open.clear();
    until("the same ports", || r.ports() == ports).await;
    // It says nothing for a moment: nobody is told for that.
    r.now().silent = true;
    tokio::time::sleep(Duration::from_millis(400)).await;
    r.now().silent = false;
    assert_eq!(
        host.reach.borrow().clone().invite_relays,
        before.invite_relays
    );
    host.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_router_that_answers_late_or_has_rules_of_its_own() {
    let data = tempfile::tempdir().unwrap();
    let dir = community(data.path());
    let r = FakeRouter::new([81, 2, 3, 4]).await;
    r.now().permanent_only = true;
    r.now().refuses = true;
    let host = start(&dir, &r, None).await;
    let now = host.reach.borrow().clone();
    assert!(matches!(now.case, Case::LanOnly(_)), "{now:?}");
    assert!(!now.router_silent(), "it did answer");
    // Somebody switches it on while we host.
    r.now().refuses = false;
    until("the open ports", || {
        matches!(
            host.reach.borrow().clone().case,
            Case::Mapped {
                relay_mapped: true,
                ..
            }
        )
    })
    .await;
    assert!(r.now().open.iter().all(|e| e.lease == 0));
    host.stop().await.unwrap();
    assert_eq!(r.now().open, [], "they would stay for good");
}
