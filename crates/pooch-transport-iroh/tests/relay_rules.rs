//! Who gets how much from the community's relay, over the real thing on
//! localhost: endpoints without any socket of their own, so that every
//! byte goes through the relay.
#![allow(clippy::unwrap_used)]

use std::net::SocketAddr;
use std::time::{Duration, Instant};

use pooch_transport::{DialInfo, Frame, PeerId, Transport, TransportEvent};
use pooch_transport_iroh::{CommunityRelay, IrohConfig, IrohTransport, RelayRules, endpoint_id};

const WAIT: Duration = Duration::from_secs(30);

fn key(label: &str) -> [u8; 32] {
    pooch_crypto::hash_blake3(label.as_bytes()).0
}

fn id(label: &str) -> PeerId {
    PeerId(endpoint_id(&key(label)))
}

fn localhost() -> SocketAddr {
    "127.0.0.1:0".parse().unwrap()
}

async fn community() -> CommunityRelay {
    let rules = RelayRules::Community {
        server: id("server"),
    };
    CommunityRelay::spawn(localhost(), rules).await.unwrap()
}

/// An endpoint that has only the relay.
async fn endpoint(relay: &CommunityRelay, label: &str) -> IrohTransport {
    let mut cfg = IrohConfig::new(key(label), Some(relay.url().into()));
    cfg.relay_only = true;
    let net = IrohTransport::bind(cfg).await.unwrap();
    tokio::time::timeout(WAIT, net.online()).await.unwrap();
    net
}

/// Connects `a` to `b` and sends `total` bytes across; returns how long
/// that took, or `None` if it wasn't done within `limit`.
async fn send(
    a: &mut IrohTransport,
    b: &mut IrohTransport,
    total: usize,
    limit: Duration,
) -> Option<Duration> {
    let to: DialInfo = b.dial_info();
    a.connect(&to).unwrap();
    let up =
        async { while !matches!(a.next_event().await, Some(TransportEvent::PeerUp { .. })) {} };
    tokio::time::timeout(WAIT, up).await.unwrap();
    let start = Instant::now();
    let chunk = 24 * 1024;
    for _ in 0..total.div_ceil(chunk) {
        let frame = Frame::new(vec![7; chunk]).unwrap();
        a.send(&to.peer, frame).unwrap();
    }
    let arrived = async {
        let mut got = 0;
        while got < total {
            if let Some(TransportEvent::Frame { frame, .. }) = b.next_event().await {
                got += frame.len();
            }
        }
    };
    tokio::time::timeout(limit, arrived).await.ok()?;
    Some(start.elapsed())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_strangers_get_a_trickle_and_a_member_does_not_feel_it() {
    let relay = community().await;
    let (mut a, mut b) = (endpoint(&relay, "x").await, endpoint(&relay, "y").await);
    // Paid for: 256 KiB at once, then 32 KiB a second.
    let took = send(&mut a, &mut b, 512 * 1024, Duration::from_secs(5)).await;
    assert_eq!(took, None, "512 KiB takes a guest at least 8 s");

    // The same between a member and the server, meanwhile.
    relay.set_members([id("ann")].into());
    let (mut ann, mut server) = (
        endpoint(&relay, "ann").await,
        endpoint(&relay, "server").await,
    );
    let took = send(&mut ann, &mut server, 2 * 1024 * 1024, WAIT).await;
    assert!(took.is_some(), "a member has no limit");
    for t in [a, b, ann, server] {
        t.shutdown().await;
    }
    relay.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_joining_needs_goes_through_at_once() {
    let relay = community().await;
    let mut server = endpoint(&relay, "server").await;
    let mut new = endpoint(&relay, "new").await;
    let took = send(&mut new, &mut server, 96 * 1024, WAIT).await.unwrap();
    assert!(took < Duration::from_secs(5), "{took:?}");
    new.shutdown().await;
    server.shutdown().await;
    relay.shutdown().await;
}

/// Nobody is thrown off for it, and nothing starts again.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_new_address_disturbs_nobody_on_the_relay() {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    let mut relay = community().await;
    let mut on_it = tokio::net::TcpStream::connect(relay.addr()).await.unwrap();
    let ping = b"GET /ping HTTP/1.1\r\nHost: a\r\n\r\n";
    let mut answer = [0; 512];
    on_it.write_all(ping).await.unwrap();
    assert!(on_it.read(&mut answer).await.unwrap() > 0);
    let other = format!("http://localhost:{}", relay.addr().port());
    relay.answer_to(std::slice::from_ref(&other)).unwrap();
    // The same connection goes on.
    on_it.write_all(ping).await.unwrap();
    let n = tokio::time::timeout(WAIT, on_it.read(&mut answer)).await;
    let n = n.unwrap().unwrap_or(0);
    assert!(
        answer[..n].starts_with(b"HTTP/1.1 200"),
        "the relay hung up"
    );
    relay.shutdown().await;
}

/// The host's address changed: the same relay answers under the new one as
/// well, and who was on it finds back by itself.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_relay_answers_to_a_new_address_without_stopping() {
    let mut relay = community().await;
    let mut server = endpoint(&relay, "server").await;
    let port = relay.addr().port();
    let other = format!("http://localhost:{port}");
    let at_other = |label: &str| {
        let mut cfg = IrohConfig::new(key(label), Some(other.clone()));
        cfg.relay_only = true;
        IrohTransport::bind(cfg)
    };
    let early = at_other("early").await.unwrap();
    let wait = Duration::from_secs(3);
    let refused = tokio::time::timeout(wait, early.online()).await;
    assert!(refused.is_err(), "it doesn't know that name yet");
    early.shutdown().await;

    relay.answer_to(std::slice::from_ref(&other)).unwrap();
    let mut ann = at_other("ann").await.unwrap();
    tokio::time::timeout(WAIT, ann.online()).await.unwrap();
    // And the server came back to it.
    tokio::time::timeout(WAIT, server.online()).await.unwrap();
    let took = send(&mut ann, &mut server, 1024, WAIT).await;
    assert!(took.is_some());
    for t in [ann, server] {
        t.shutdown().await;
    }
    relay.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_relay_stops_with_people_on_it_and_its_port_is_free_again() {
    let relay = community().await;
    let ann = endpoint(&relay, "ann").await;
    let at = relay.addr();
    tokio::time::timeout(Duration::from_secs(10), relay.shutdown())
        .await
        .expect("it waits for nobody");
    let rules = RelayRules::Open;
    let again = CommunityRelay::spawn(at, rules).await.unwrap();
    again.shutdown().await;
    ann.shutdown().await;
}
