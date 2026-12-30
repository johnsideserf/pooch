//! Malicious peers: oversized frames, garbage, entries whose parents never
//! arrive, duplicate floods, a peer claiming to be the server. Each target
//! must not crash, must stay within its memory limits throughout, must
//! reject the peer, and must keep syncing with everyone else.
#![allow(clippy::unwrap_used)]

use pooch_sim::{Attack, Sim, SimBuilder};
use pooch_sync::{Limits, RejectReason};
use pooch_wire::body::Role as Rank;

fn attacked(seed: u64, attack: Attack) -> Sim {
    let mut sim = SimBuilder::new(seed)
        .member("alice", Rank::Admin)
        .member("bob", Rank::Member)
        .channel("general")
        .adversary("mallory", attack, &["server", "alice"])
        .preload()
        .build();
    let limits = Limits::default();
    let mallory = sim.peer("mallory").unwrap();
    for i in 0..300 {
        if i % 10 == 0 {
            let who = if i % 20 == 0 { "alice" } else { "bob" };
            sim.post(who, "general", &format!("msg {i}")).unwrap();
        }
        sim.step();
        for n in ["server", "alice", "bob"] {
            let s = sim.sync(n).unwrap();
            assert!(s.parked_count() <= limits.max_parked, "{n} parked");
            assert!(s.missing_count() <= limits.max_missing, "{n} missing");
            assert!(s.inflight_count() <= 64, "{n} inflight");
        }
    }
    for n in ["server", "alice"] {
        let s = sim.sync(n).unwrap();
        assert!(
            s.rejected().contains_key(&mallory),
            "{n} did not reject {attack:?}: {}",
            sim.describe()
        );
        // Nothing from the attacker is left behind.
        assert_eq!(s.parked_count(), 0, "{n}");
    }
    if let Err(e) = sim.run_until_quiet(4000) {
        panic!("{e}");
    }
    if let Err(e) = sim.check_converged() {
        panic!("{e}");
    }
    let adv = sim.node("mallory").unwrap().adversary().unwrap();
    assert!(adv.frames_sent() > 0);
    sim
}

fn reason(sim: &Sim, node: &str) -> RejectReason {
    let mallory = sim.peer("mallory").unwrap();
    sim.sync(node).unwrap().rejected()[&mallory].clone()
}

#[test]
fn oversized_frames_get_the_peer_rejected() {
    let sim = attacked(21, Attack::Oversized);
    for n in ["server", "alice"] {
        assert_eq!(reason(&sim, n), RejectReason::OversizedFrame);
    }
    assert!(sim.net().stats().oversized_rejected > 0);
    // No oversized frame was ever handed to a node.
    assert!(sim.net().stats().largest_frame_delivered <= pooch_transport::MAX_FRAME);
}

#[test]
fn garbage_gets_the_peer_rejected() {
    let sim = attacked(22, Attack::Garbage);
    for n in ["server", "alice"] {
        assert!(matches!(reason(&sim, n), RejectReason::Garbage(_)));
    }
}

#[test]
fn missing_parents_forever_are_bounded_then_rejected() {
    let sim = attacked(23, Attack::MissingParents);
    for n in ["server", "alice"] {
        // Parked entries hit the per-peer cap (2048), and the peer goes.
        assert_eq!(reason(&sim, n), RejectReason::TooManyParked, "{n}");
        // Nothing the attacker sent was stored.
        let s = sim.sync(n).unwrap();
        assert_eq!(s.store().len(), sim.store("bob").unwrap().len());
    }
}

#[test]
fn duplicate_floods_get_the_peer_rejected() {
    let sim = attacked(24, Attack::DuplicateFlood);
    for n in ["server", "alice"] {
        assert_eq!(reason(&sim, n), RejectReason::TooManyStrikes);
        // A flood of unsolicited entries is never decoded or stored.
        let s = sim.sync(n).unwrap();
        assert!(s.stats().entries_received < 1000, "{n}: {:?}", s.stats());
    }
}

#[test]
fn a_peer_claiming_to_be_the_server_is_rejected() {
    let sim = attacked(25, Attack::ImpostorServer);
    for n in ["server", "alice"] {
        assert_eq!(reason(&sim, n), RejectReason::ImpostorServer);
    }
}
