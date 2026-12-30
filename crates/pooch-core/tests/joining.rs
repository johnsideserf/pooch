//! Joining when the network doesn't play along: the first try fails, the
//! connection drops halfway, the time runs out. After every one of them
//! the same link still works, also one that works once.
#![allow(clippy::unwrap_used)]

use std::path::Path;
use std::time::{Duration, Instant};

use pooch_core::CoreError;
use pooch_core::memnet::MemCommunity;
use pooch_core::net::{HostStart, JoinAs, join, start_host};
use pooch_core::profile::Settings;
use pooch_core::setup::{HostSetup, create_community};
use pooch_store::paths;
use pooch_transport::PeerId;
use pooch_transport_mem::Faults;
use pooch_wire::Kind;

/// Members, the server not counted.
fn people(c: &MemCommunity) -> usize {
    let state = c.host.store().membership().state();
    let all = state.members.keys();
    all.filter(|id| !state.servers.contains(id)).count()
}

/// How often the server let somebody in (it was let in itself, once).
fn let_in(c: &MemCommunity) -> usize {
    let view = c.host.store().membership();
    let all = view.entries().iter();
    all.filter(|e| e.entry().kind == Kind::MEMBER_ADD).count() - 1
}

/// A network where a frame is under way for a while, so that a cut can
/// catch it there.
fn slow(c: &MemCommunity) {
    c.net.set_faults(Faults {
        min_delay: 3,
        max_delay: 3,
        ..Faults::NONE
    });
}

/// Leaves the joiner alone on the network.
fn cut_off(c: &MemCommunity, joiner: PeerId) {
    c.net.partition(&[vec![joiner]]);
}

/// What an unfinished join left on Ann's computer.
fn left_over(data: &Path) -> usize {
    std::fs::read_dir(data.join("at-ann/joining")).map_or(0, |d| d.count())
}

fn reads_the_welcome(c: &mut MemCommunity, name: &str) {
    let general = c.node(name).unwrap().core.channel("general").unwrap();
    c.run_until(400, |c| {
        let v = c.nodes[name].core.view(&general);
        v.is_some_and(|v| v.messages.iter().any(|m| m.text == "Welcome to pack!"))
    })
    .unwrap();
}

#[test]
fn joining_goes_on_after_the_first_try_failed() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = MemCommunity::new(dir.path(), "pack", 31).unwrap();
    let link = c.invite(Some(1)).unwrap();
    let mut n = 0;
    c.join_while("ann", &link, None, |c, joiner| {
        n += 1;
        match n {
            1 => cut_off(c, joiner),
            100 => c.net.heal(),
            _ => {}
        }
    })
    .unwrap();
    assert!(n > 100, "it was cut off meanwhile");
    assert_eq!(people(&c), 2);
    assert_eq!(left_over(dir.path()), 0);
}

#[test]
fn a_one_use_link_survives_a_drop_after_the_server_let_you_in() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = MemCommunity::new(dir.path(), "pack", 32).unwrap();
    let link = c.invite(Some(1)).unwrap();
    slow(&c);
    let (mut dropped, mut n) = (false, 0);
    c.join_while("ann", &link, None, |c, joiner| {
        if !dropped && people(c) == 2 {
            // The answer is on its way and never arrives.
            dropped = true;
            cut_off(c, joiner);
        } else if dropped {
            n += 1;
            if n == 5 {
                c.net.heal();
            }
        }
    })
    .unwrap();
    assert!(dropped, "it was cut off after the server let it in");
    assert_eq!(people(&c), 2, "one new person, not two");
    assert_eq!(let_in(&c), 1);
    reads_the_welcome(&mut c, "ann");
}

#[test]
fn a_link_still_works_after_a_drop_before_the_request_arrived() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = MemCommunity::new(dir.path(), "pack", 33).unwrap();
    let link = c.invite(Some(1)).unwrap();
    let data = dir.path().to_path_buf();
    slow(&c);
    let (mut dropped, mut n) = (false, 0);
    c.join_while("ann", &link, None, |c, joiner| {
        // Written down means: the request is going out this very step.
        if !dropped && left_over(&data) == 1 {
            dropped = true;
            assert_eq!(people(c), 1, "the server hasn't had it yet");
            cut_off(c, joiner);
        } else if dropped {
            n += 1;
            if n == 5 {
                c.net.heal();
            }
        }
    })
    .unwrap();
    assert!(dropped);
    assert_eq!(people(&c), 2);
    reads_the_welcome(&mut c, "ann");
}

#[test]
fn giving_up_halfway_leaves_no_profile_and_the_same_link_works_later() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = MemCommunity::new(dir.path(), "pack", 34).unwrap();
    let link = c.invite(Some(1)).unwrap();
    slow(&c);
    let e = c
        .join_while("ann", &link, None, |c, joiner| {
            if people(c) == 2 {
                cut_off(c, joiner);
            }
        })
        .unwrap_err();
    assert_eq!(e.code(), "net.unreachable", "{e}");
    let hex = c.host.store().community().to_hex();
    let mine = paths::community_dir(dir.path(), &hex).join("member-ann");
    assert!(!mine.exists(), "nothing half made");
    c.net.heal();

    // Much later, or after a restart: the same person, not a second one.
    c.join("ann", &link, None).unwrap();
    assert_eq!(people(&c), 2);
    assert_eq!(let_in(&c), 1);
    reads_the_welcome(&mut c, "ann");
    assert_eq!(left_over(dir.path()), 0);

    // It let one person in, and that was it.
    let e = c.join("bea", &link, None).unwrap_err();
    assert_eq!(e.code(), "invite.used_up", "{e}");
    let beas = std::fs::read_dir(dir.path().join("at-bea/joining"));
    assert_eq!(beas.unwrap().count(), 0, "a refusal is the end of it");
}

#[test]
fn a_refusal_ends_it_at_once() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = MemCommunity::new(dir.path(), "pack", 35).unwrap();
    let link = c.invite(None).unwrap();
    c.host.revoke_invites().unwrap();
    let mut steps = 0;
    let e = c
        .join_while("ann", &link, None, |_, _| steps += 1)
        .unwrap_err();
    assert_eq!(e.code(), "invite.withdrawn", "{e}");
    assert!(steps < 40, "no second try: {steps} steps");
}

/// Over real Iroh, as in the first test round: the host isn't there yet.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_host_that_starts_while_somebody_is_joining_lets_them_in() {
    let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let made = create_community(
        a.path(),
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
    let code = made.code_to_save().unwrap().text();
    made.code_saved(&[(0, code.group(0)), (1, code.group(1))])
        .unwrap();
    let opts = || HostStart {
        port_mapping: Some(false),
        ..HostStart::default()
    };
    let me = || JoinAs::Person {
        device_name: "mac".into(),
    };
    let host = start_host(&made.host_dir, opts()).await.unwrap();
    let link = host.link.clone();
    host.stop().await.unwrap();

    // Nobody there: it takes its time, and then says what is true.
    let (start, limit) = (Instant::now(), Duration::from_secs(14));
    let e = join(b.path(), &link, me(), limit).await.unwrap_err();
    assert!(
        matches!(e, CoreError::Unreachable { .. }),
        "{e}: {}",
        e.detail()
    );
    assert!(start.elapsed() >= limit, "gave up too early");
    assert!(start.elapsed() < limit * 2, "{:?}", start.elapsed());
    assert!(paths::list_communities(b.path()).unwrap().is_empty());

    // The same link again, and this time the host comes up meanwhile.
    let dir = made.host_dir.clone();
    let later = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(11)).await;
        start_host(&dir, opts()).await.unwrap()
    });
    let s = join(b.path(), &link, me(), Duration::from_secs(60))
        .await
        .unwrap();
    s.close().await;
    let left = std::fs::read_dir(b.path().join("joining")).unwrap();
    assert_eq!(left.count(), 0, "the code waits in the profile only");
    let hex = pooch_core::net::community_of_link(&link).unwrap().to_hex();
    let waiting = paths::me_dir(b.path(), &hex).join(pooch_core::recovery::FILE);
    assert!(waiting.exists());
    let host = later.await.unwrap();

    // Somebody the server says no to, on another computer: nothing is left.
    let c = tempfile::tempdir().unwrap();
    let (reply, done) = tokio::sync::oneshot::channel();
    let off = pooch_core::net::HostCmd::RevokeInvites { reply };
    host.cmd.send(off).await.unwrap();
    done.await.unwrap().unwrap();
    let limit = Duration::from_secs(30);
    let e = join(c.path(), &link, me(), limit).await.unwrap_err();
    assert_eq!(e.code(), "invite.withdrawn", "{e}");
    let left = std::fs::read_dir(c.path().join("joining")).unwrap();
    assert_eq!(left.count(), 0, "with a code in it");
    host.stop().await.unwrap();
}
