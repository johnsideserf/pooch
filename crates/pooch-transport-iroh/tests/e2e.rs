//! End to end over real Iroh QUIC on localhost: a community relay, a
//! server node and two members sync a channel.
//!
//! - The relay is an in-process `iroh-relay` server on 127.0.0.1 (plain
//!   HTTP), standing in for the one the community server runs.
//! - Alice is relay-only (no UDP sockets at all), so everything she sends
//!   and receives goes through that relay. Bob has a direct path too.
//! - Both start from the community genesis alone, backfill the setup from
//!   the server, then exchange messages through it.
//!
//! No public relays, no address lookup, no network beyond localhost.
#![allow(clippy::unwrap_used)]

use std::time::{Duration, Instant};

use pooch_log::CommunityStore;
use pooch_sim::{Author, T0, key_from};
use pooch_sync::{NodeConfig, SyncNode, flush, pump};
use pooch_transport::{PeerId, Transport};
use pooch_transport_iroh::{CommunityRelay, DialAddr, IrohConfig, IrohTransport, RelayRules};
use pooch_wire::body::{Body, ChannelCreate, MemberAdd};

const TICK: Duration = Duration::from_millis(20);
const DEADLINE: Duration = Duration::from_secs(60);

struct Node {
    name: &'static str,
    sync: SyncNode,
    net: IrohTransport,
}

fn key_bytes(label: &str) -> [u8; 32] {
    pooch_crypto::hash_blake3(label.as_bytes()).0
}

/// Ticks every node until `done` holds, or panics at the deadline.
async fn run_until(nodes: &mut [Node], now: &mut u64, what: &str, done: impl Fn(&[Node]) -> bool) {
    let start = Instant::now();
    while !done(nodes) {
        assert!(
            start.elapsed() < DEADLINE,
            "timed out waiting for {what}: {}",
            nodes
                .iter()
                .map(|n| format!(
                    "{}: {} entries, peers {:?}",
                    n.name,
                    n.sync.store().len(),
                    n.sync.ready_peers()
                ))
                .collect::<Vec<_>>()
                .join("; ")
        );
        *now += 1;
        for n in nodes.iter_mut() {
            pump(&mut n.sync, &mut n.net);
            n.sync.tick(*now);
            flush(&mut n.sync, &mut n.net);
        }
        tokio::time::sleep(TICK).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn relay_server_and_two_members_sync_a_channel() {
    let localhost = "127.0.0.1:0".parse().unwrap();
    let rules = RelayRules::Community {
        server: PeerId(pooch_transport_iroh::endpoint_id(&key_bytes(
            "e2e/server-endpoint",
        ))),
    };
    let relay = CommunityRelay::spawn(localhost, rules).await.unwrap();

    // The community, as the server holds it.
    let (mut owner, genesis) = Author::found(key_from("e2e/owner"), "pack", T0);
    let c = genesis.id();
    let mut store = CommunityStore::new(genesis.bytes()).unwrap();
    let mut members = Vec::new();
    for name in ["alice", "bob"] {
        let (a, g) = Author::new_identity(
            key_from(&format!("e2e/{name}")),
            c,
            &store.heads(&c),
            None,
            T0,
        );
        store.insert(g.bytes()).unwrap();
        let add = owner.membership(&store, &Body::MemberAdd(MemberAdd { identity: a.id() }), T0);
        store.insert(add.bytes()).unwrap();
        members.push(a);
    }
    let create = owner.membership(
        &store,
        &Body::ChannelCreate(ChannelCreate {
            name: "general".into(),
            topic: String::new(),
        }),
        T0,
    );
    store.insert(create.bytes()).unwrap();
    let general = create.id();
    let setup_len = store.len();

    // The server node and its invite (endpoint ID, relay URL, addresses).
    let statement_key = key_from("e2e/statements");
    let statement_pub = statement_key.public();
    let mut server_cfg =
        IrohConfig::new(key_bytes("e2e/server-endpoint"), Some(relay.url().into()));
    server_cfg.bind = vec![localhost];
    let server_net = IrohTransport::bind(server_cfg).await.unwrap();
    let invite = server_net.dial_info();
    let server_peer = server_net.local_peer();
    let server = Node {
        name: "server",
        // The server here is not an identity, so its statements serve
        // fork detection only (spike 2), not anchoring (spike 8).
        sync: SyncNode::from_store(NodeConfig::server(genesis.id(), statement_key), store),
        net: server_net,
    };

    // Two members who know only the genesis and the invite.
    let mut alice_cfg = IrohConfig::new(key_bytes("e2e/alice-endpoint"), Some(relay.url().into()));
    alice_cfg.relay_only = true;
    let mut bob_cfg = IrohConfig::new(key_bytes("e2e/bob-endpoint"), Some(relay.url().into()));
    bob_cfg.bind = vec![localhost];
    let mut nodes = vec![server];
    for (name, cfg) in [("alice", alice_cfg), ("bob", bob_cfg)] {
        let net = IrohTransport::bind(cfg).await.unwrap();
        let sync = SyncNode::new(
            NodeConfig::member(server_peer, statement_pub),
            genesis.bytes(),
        )
        .unwrap();
        nodes.push(Node { name, sync, net });
    }
    // Alice has no UDP socket and advertises no direct address: the relay
    // is her only path.
    let alice_addr = DialAddr::decode(&nodes[1].net.dial_info().addr).unwrap();
    assert!(alice_addr.direct.is_empty());
    assert_eq!(alice_addr.relay.as_deref(), Some(relay.url()));
    for n in &nodes {
        tokio::time::timeout(DEADLINE, n.net.online())
            .await
            .unwrap_or_else(|_| panic!("{} never reached the relay", n.name));
    }
    for n in nodes.iter_mut().skip(1) {
        n.net.connect(&invite).unwrap();
    }

    let mut now = 0;
    run_until(&mut nodes, &mut now, "backfill", |ns| {
        ns.iter().all(|n| n.sync.store().len() == setup_len)
    })
    .await;

    // Alice and Bob talk in #general, through the server.
    let mut alice = members.remove(0);
    let mut bob = members.remove(0);
    let hi = alice.say(
        nodes[1].sync.store(),
        general,
        "hi bob, via the relay",
        T0 + 1,
    );
    nodes[1].sync.add_local(hi.bytes()).unwrap();
    let yo = bob.say(nodes[2].sync.store(), general, "hi alice", T0 + 2);
    nodes[2].sync.add_local(yo.bytes()).unwrap();
    // A large message, close to the frame budget.
    let big_text = "w".repeat(nodes[2].sync.max_entry_bytes() - 600);
    let big = bob.say(nodes[2].sync.store(), general, &big_text, T0 + 3);
    nodes[2].sync.add_local(big.bytes()).unwrap();

    run_until(&mut nodes, &mut now, "messages", |ns| {
        ns.iter().all(|n| {
            [hi.id(), yo.id(), big.id()]
                .iter()
                .all(|id| n.sync.store().contains(id))
        })
    })
    .await;

    for n in &nodes {
        assert_eq!(n.sync.store().len(), setup_len + 3, "{}", n.name);
        assert!(n.sync.stats().largest_frame_sent <= pooch_transport::MAX_FRAME);
        assert!(
            n.sync.rejected().is_empty(),
            "{}: {:?}",
            n.name,
            n.sync.rejected()
        );
    }
    let order = |n: &Node| n.sync.store().display_order(&general).unwrap();
    assert_eq!(order(&nodes[0]), order(&nodes[1]));
    assert_eq!(order(&nodes[0]), order(&nodes[2]));
    // The server signed heads statements and both members checked them.
    for n in &nodes[1..] {
        assert!(n.sync.last_statement().is_none());
        assert!(n.sync.statements().count() > 0, "{}", n.name);
        assert!(n.sync.fork_proofs().is_empty());
    }

    for n in nodes {
        n.net.shutdown().await;
    }
    relay.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_device_that_was_restarted_gets_in_while_its_old_connection_lingers() {
    use pooch_transport::TransportEvent;

    let localhost: std::net::SocketAddr = "127.0.0.1:0".parse().unwrap();
    let bind = |key| {
        let mut cfg = IrohConfig::new(key, None);
        cfg.bind = vec![localhost];
        IrohTransport::bind(cfg)
    };
    // The case that matters: the device's ID is the higher one.
    let (a, b) = (key_bytes("e2e/restart-a"), key_bytes("e2e/restart-b"));
    let id = pooch_transport_iroh::endpoint_id;
    let (server, device) = if id(&a) < id(&b) { (a, b) } else { (b, a) };
    let mut server = bind(server).await.unwrap();
    let to = server.dial_info();

    let mut before = bind(device).await.unwrap();
    before.connect(&to).unwrap();
    let ups = async |server: &mut IrohTransport| loop {
        match server.next_event().await {
            Some(TransportEvent::PeerUp { .. }) => break,
            Some(_) => {}
            None => panic!("transport closed"),
        }
    };
    let up = tokio::time::timeout(DEADLINE, ups(&mut server)).await;
    up.unwrap();

    // `before` never says goodbye, as when the power goes.
    let mut after = bind(device).await.unwrap();
    after.connect(&to).unwrap();
    let up = tokio::time::timeout(Duration::from_secs(5), ups(&mut server)).await;
    up.expect("the new connection was turned away for the dead one");
    after.shutdown().await;
    before.shutdown().await;
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_declared_frame_over_the_limit_drops_the_connection_unread() {
    use iroh::endpoint::presets;
    use pooch_transport::{GoneReason, MAX_FRAME, TransportEvent};

    let localhost: std::net::SocketAddr = "127.0.0.1:0".parse().unwrap();
    let mut cfg = IrohConfig::new(key_bytes("e2e/victim"), None);
    cfg.bind = vec![localhost];
    let mut victim = IrohTransport::bind(cfg).await.unwrap();
    let addr = DialAddr::decode(&victim.dial_info().addr).unwrap();

    // A raw Iroh endpoint that speaks the ALPN but lies about frame sizes.
    let raw = iroh::Endpoint::builder(presets::Minimal)
        .relay_mode(iroh::RelayMode::Disabled)
        .clear_address_lookup()
        .clear_ip_transports()
        .bind_addr(localhost)
        .unwrap()
        .bind()
        .await
        .unwrap();
    let id = iroh::PublicKey::from_bytes(&victim.local_peer().0).unwrap();
    let mut to = iroh::EndpointAddr::new(id);
    for a in &addr.direct {
        to = to.with_ip_addr(*a);
    }
    let conn = raw.connect(to, pooch_transport_iroh::ALPN).await.unwrap();
    let mut s = conn.open_uni().await.unwrap();
    let declared = u32::try_from(MAX_FRAME + 1).unwrap();
    // The victim may drop the connection as soon as it reads the length
    // prefix, so these writes are allowed to fail: what matters is the
    // victim's reaction below, not whether our bytes all got out.
    let _ = s.write_all(&declared.to_be_bytes()).await;
    let _ = s.write_all(&[0u8; 64]).await;

    let mut saw_up = false;
    let gone = tokio::time::timeout(DEADLINE, async {
        loop {
            match victim.next_event().await {
                Some(TransportEvent::PeerUp { .. }) => saw_up = true,
                Some(TransportEvent::PeerGone { reason, .. }) => break reason,
                Some(TransportEvent::Frame { .. }) => panic!("a frame was delivered"),
                None => panic!("transport closed"),
            }
        }
    })
    .await
    .unwrap();
    assert!(saw_up);
    assert_eq!(gone, GoneReason::OversizedFrame { len: MAX_FRAME + 1 });
    raw.close().await;
    victim.shutdown().await;
}
