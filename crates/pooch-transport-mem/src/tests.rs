use super::*;

fn p(n: u8) -> PeerId {
    PeerId([n; 32])
}

fn drain(t: &mut MemTransport) -> Vec<TransportEvent> {
    std::iter::from_fn(|| t.poll_event()).collect()
}

fn frame(bytes: &[u8]) -> Frame {
    Frame::new(bytes.to_vec()).unwrap()
}

fn connected_pair(seed: u64) -> (MemNetwork, MemTransport, MemTransport) {
    let net = MemNetwork::new(seed);
    let mut a = net.add_node(p(1));
    let mut b = net.add_node(p(2));
    a.connect(&b.dial_info()).unwrap();
    net.advance();
    assert_eq!(
        drain(&mut a),
        vec![TransportEvent::PeerUp {
            peer: p(2),
            inbound: false
        }]
    );
    assert_eq!(
        drain(&mut b),
        vec![TransportEvent::PeerUp {
            peer: p(1),
            inbound: true
        }]
    );
    (net, a, b)
}

#[test]
fn frames_are_delivered_after_the_delay() {
    let (net, mut a, mut b) = connected_pair(1);
    a.send(&p(2), frame(b"hi")).unwrap();
    assert!(drain(&mut b).is_empty(), "nothing before the tick");
    net.advance();
    assert_eq!(
        drain(&mut b),
        vec![TransportEvent::Frame {
            from: p(1),
            frame: frame(b"hi")
        }]
    );
}

#[test]
fn sending_without_a_link_fails() {
    let net = MemNetwork::new(1);
    let mut a = net.add_node(p(1));
    let _b = net.add_node(p(2));
    assert_eq!(
        a.send(&p(2), frame(b"x")),
        Err(TransportError::NotConnected(p(2)))
    );
}

#[test]
fn partition_cuts_links_and_drops_frames_in_flight() {
    let (net, mut a, mut b) = connected_pair(1);
    a.send(&p(2), frame(b"lost")).unwrap();
    net.partition(&[vec![p(1)], vec![p(2)]]);
    let gone = TransportEvent::PeerGone {
        peer: p(2),
        reason: GoneReason::Unreachable,
    };
    assert_eq!(drain(&mut a), vec![gone]);
    net.advance();
    // b sees the link drop but never the frame.
    assert_eq!(
        drain(&mut b),
        vec![TransportEvent::PeerGone {
            peer: p(1),
            reason: GoneReason::Unreachable
        }]
    );
    assert_eq!(net.stats().frames_dropped, 1);
    // Dialling across the partition fails.
    a.connect(&b.dial_info()).unwrap();
    net.advance();
    assert!(matches!(
        drain(&mut a).as_slice(),
        [TransportEvent::PeerGone {
            reason: GoneReason::Unreachable,
            ..
        }]
    ));
    // After healing, a new dial works.
    net.heal();
    a.connect(&b.dial_info()).unwrap();
    net.advance();
    assert!(net.connected(&p(1), &p(2)));
}

#[test]
fn oversized_raw_frame_is_never_delivered() {
    let net = MemNetwork::new(1);
    let mut a = net.add_node(p(1));
    let mut b = net.add_node_with_limit(p(2), 1000);
    a.connect(&b.dial_info()).unwrap();
    net.advance();
    drain(&mut a);
    drain(&mut b);
    // a's own limit is 30 KiB, so it may send 1001 bytes; b only takes 1000.
    assert!(a.send(&p(2), frame(&[0; 1001])).is_ok());
    net.advance();
    assert_eq!(
        drain(&mut b),
        vec![TransportEvent::PeerGone {
            peer: p(1),
            reason: GoneReason::OversizedFrame { len: 1001 }
        }]
    );
    assert_eq!(net.stats().oversized_rejected, 1);
    assert!(!net.connected(&p(1), &p(2)));

    // ...and raw injection above MAX_FRAME is refused by the receiver too.
    let mut c = net.add_node(p(3));
    a.connect(&c.dial_info()).unwrap();
    net.advance();
    drain(&mut c);
    net.inject_raw(p(1), p(3), vec![7; MAX_FRAME + 1]).unwrap();
    net.advance();
    assert_eq!(
        drain(&mut c),
        vec![TransportEvent::PeerGone {
            peer: p(1),
            reason: GoneReason::OversizedFrame { len: MAX_FRAME + 1 }
        }]
    );
}

#[test]
fn crash_cuts_links_and_restart_starts_empty() {
    let (net, mut a, mut b) = connected_pair(1);
    a.send(&p(2), frame(b"x")).unwrap();
    net.crash(p(2));
    net.advance();
    assert!(drain(&mut b).is_empty(), "a crashed node sees nothing");
    assert_eq!(
        drain(&mut a),
        vec![TransportEvent::PeerGone {
            peer: p(2),
            reason: GoneReason::Unreachable
        }]
    );
    assert_eq!(b.send(&p(1), frame(b"y")), Err(TransportError::Closed));
    net.restart(p(2));
    b.connect(&a.dial_info()).unwrap();
    net.advance();
    assert!(net.connected(&p(1), &p(2)));
}

#[test]
fn faults_are_deterministic_for_a_seed() {
    fn run(seed: u64) -> (Vec<TransportEvent>, NetStats) {
        let (net, mut a, mut b) = connected_pair(seed);
        net.set_faults(Faults {
            drop_per_mille: 200,
            dup_per_mille: 200,
            min_delay: 1,
            max_delay: 6,
        });
        for i in 0..200u8 {
            a.send(&p(2), frame(&[i])).unwrap();
        }
        for _ in 0..10 {
            net.advance();
        }
        (drain(&mut b), net.stats())
    }
    let (ev1, s1) = run(42);
    let (ev2, s2) = run(42);
    assert_eq!(ev1, ev2);
    assert_eq!(s1, s2);
    assert!(s1.frames_dropped > 0 && s1.frames_duplicated > 0);
    // Delays reorder frames.
    let order: Vec<u8> = ev1
        .iter()
        .filter_map(|e| match e {
            TransportEvent::Frame { frame, .. } => Some(frame.as_bytes()[0]),
            _ => None,
        })
        .collect();
    assert!(order.windows(2).any(|w| w[0] > w[1]), "some reordering");
    let (ev3, _) = run(43);
    assert_ne!(ev1, ev3, "a different seed gives a different run");
}

#[test]
fn disconnect_tells_both_ends() {
    let (_net, mut a, mut b) = connected_pair(1);
    a.disconnect(&p(2));
    assert_eq!(
        drain(&mut a),
        vec![TransportEvent::PeerGone {
            peer: p(2),
            reason: GoneReason::Closed
        }]
    );
    assert_eq!(
        drain(&mut b),
        vec![TransportEvent::PeerGone {
            peer: p(1),
            reason: GoneReason::Closed
        }]
    );
}

#[test]
fn rng_basics() {
    let mut r = SimRng::new(7);
    let mut s = SimRng::new(7);
    for _ in 0..100 {
        assert_eq!(r.next_u64(), s.next_u64());
    }
    for _ in 0..1000 {
        assert!(r.below(10) < 10);
        let x = r.range(3, 5);
        assert!((3..=5).contains(&x));
    }
    assert_eq!(r.below(0), 0);
    assert!(!r.chance(0));
    assert!(r.chance(1000));
}
