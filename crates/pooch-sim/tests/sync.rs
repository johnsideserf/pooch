//! Sync behaviour: frame limits with large entries, resuming an
//! interrupted backfill, preferring the server, and Direct mode.
#![allow(clippy::unwrap_used)]

use pooch_sim::{Sim, SimBuilder, SimError};
use pooch_sync::LocalError;
use pooch_sync::msg::max_entry_bytes;
use pooch_transport::MAX_FRAME;
use pooch_wire::body::Role as Rank;

fn settle(sim: &mut Sim) {
    if let Err(e) = sim.run_until_quiet(6000) {
        panic!("{e}");
    }
    if let Err(e) = sim.check_converged() {
        panic!("{e}");
    }
}

fn assert_frames_within(sim: &Sim, limit: usize) {
    let stats = sim.net().stats();
    assert!(
        stats.largest_frame_sent <= limit,
        "frame of {} bytes sent (limit {limit})",
        stats.largest_frame_sent
    );
    assert!(stats.largest_frame_delivered <= limit);
    assert_eq!(stats.oversized_rejected, 0);
    for n in sim.honest_nodes() {
        assert!(
            sim.sync(&n).unwrap().stats().largest_frame_sent <= limit,
            "{n}"
        );
    }
}

/// A text that makes a message entry of about `entry_len` bytes.
fn text_for(entry_len: usize) -> String {
    "x".repeat(entry_len.saturating_sub(400))
}

#[test]
fn batches_of_large_entries_never_exceed_the_frame_limit() {
    for max_frame in [MAX_FRAME, 4096] {
        let mut sim = SimBuilder::new(31)
            .member("alice", Rank::Member)
            .member("bob", Rank::Member)
            .channel("general")
            .max_frame(max_frame)
            .preload()
            .build();
        let big = text_for(max_entry_bytes(max_frame));
        for i in 0..40 {
            let size = if i % 3 == 0 { big.as_str() } else { "small" };
            sim.post("alice", "general", size).unwrap();
        }
        // Bob was away for all of it and backfills in one go.
        sim.crash("bob", false).unwrap();
        sim.run(5);
        sim.restart("bob").unwrap();
        settle(&mut sim);
        assert_frames_within(&sim, max_frame);
        let bob = sim.sync("bob").unwrap().stats();
        // More frames than requests: answers were split to fit.
        assert!(bob.entries_received >= 40);
        let server = sim.sync("server").unwrap().stats();
        assert!(server.frames_sent > server.wants_served, "{server:?}");
        let largest = sim.net().stats().largest_frame_delivered;
        assert!(largest > max_frame * 3 / 4, "largest frame {largest}");
    }
}

#[test]
fn an_entry_too_large_for_a_frame_is_refused_locally() {
    let mut sim = SimBuilder::new(32)
        .member("alice", Rank::Member)
        .channel("general")
        .max_frame(4096)
        .preload()
        .build();
    let too_big = "x".repeat(max_entry_bytes(4096));
    match sim.post("alice", "general", &too_big) {
        Err(SimError::Local(LocalError::TooLarge { len, max })) => {
            assert!(len > max);
            assert_eq!(max, max_entry_bytes(4096));
        }
        other => panic!("expected TooLarge, got {other:?}"),
    }
}

#[test]
fn interrupted_backfill_resumes_without_starting_over() {
    let mut sim = SimBuilder::new(33)
        .member("alice", Rank::Member)
        .member("bob", Rank::Member)
        .channel("general")
        .preload()
        .not_direct("bob")
        .build();
    sim.crash("bob", false).unwrap();
    for i in 0..400 {
        sim.post("alice", "general", &format!("history {i}"))
            .unwrap();
        if i % 50 == 0 {
            sim.step();
        }
    }
    settle(&mut sim);
    let total = sim.store("server").unwrap().len();
    sim.restart("bob").unwrap();
    // Cut the backfill twice: a partition, then a crash that keeps state.
    let mut cuts = 0;
    while sim.store("bob").unwrap().len() < total {
        sim.step();
        let have = sim.store("bob").unwrap().len();
        if cuts == 0 && have > total / 4 {
            sim.partition(&[&["server", "owner", "alice"], &["bob"]])
                .unwrap();
            sim.run(20);
            sim.heal();
            cuts += 1;
        } else if cuts == 1 && have > total / 2 {
            sim.crash("bob", true).unwrap();
            sim.run(10);
            sim.restart("bob").unwrap();
            cuts += 1;
        }
        assert!(sim.now() < 5000, "backfill stalled: {}", sim.describe());
    }
    assert_eq!(cuts, 2, "the backfill finished before it could be cut");
    settle(&mut sim);
    let stats = sim.sync("bob").unwrap().stats().clone();
    let needed = (total - 1) as u64; // all but the genesis
    // Each entry crossed the wire about once: no restart from scratch.
    assert!(
        stats.entries_received <= needed + needed / 10,
        "received {} for {needed}",
        stats.entries_received
    );
}

/// Both sides have news and more than one answer's worth in common. Each
/// `Want` then names heads the other doesn't know; before spike 10 both
/// sides sent each other the oldest entries again and again.
#[test]
fn news_on_both_sides_of_a_long_log_still_gets_across() {
    // One message each, and a long branch written offline, longer than
    // the points further back that a `Want` lists reach.
    for (seed, offline) in [(35, 1), (36, 700)] {
        let mut sim = SimBuilder::new(seed)
            .member("alice", Rank::Member)
            .member("bob", Rank::Member)
            .channel("general")
            .preload()
            .not_direct("alice")
            .not_direct("bob")
            .build();
        for i in 0..400 {
            sim.post("alice", "general", &format!("history {i}"))
                .unwrap();
            if i % 50 == 0 {
                sim.step();
            }
        }
        settle(&mut sim);
        sim.partition(&[&["server", "owner", "alice"], &["bob"]])
            .unwrap();
        for i in 0..offline {
            sim.post("bob", "general", &format!("offline {i}")).unwrap();
        }
        sim.post("alice", "general", "meanwhile").unwrap();
        sim.run(20);
        sim.heal();
        let from = sim.now();
        settle(&mut sim);
        let took = sim.now() - from;
        assert!(took < 200, "{offline} offline: {took} ticks");
    }
}

#[test]
fn backfill_prefers_the_server_and_direct_members_also_sync_directly() {
    let mut sim = SimBuilder::new(34)
        .member("alice", Rank::Member)
        .member("bob", Rank::Member)
        .member("carol", Rank::Member)
        .channel("general")
        .preload()
        .not_direct("carol")
        .build();
    settle(&mut sim);
    for i in 0..120 {
        sim.post("alice", "general", &format!("m{i}")).unwrap();
    }
    settle(&mut sim);
    let server = sim.peer("server").unwrap();
    let alice = sim.peer("alice").unwrap();
    // Bob loses everything and backfills while both the server and alice
    // have it all: the server serves it.
    sim.crash("bob", false).unwrap();
    sim.run(5);
    sim.restart("bob").unwrap();
    settle(&mut sim);
    let from = sim.sync("bob").unwrap().stats().fetched_from.clone();
    let by_server = from.get(&server).copied().unwrap_or(0);
    let by_alice = from.get(&alice).copied().unwrap_or(0);
    assert!(
        by_server >= 9 * (by_server + by_alice) / 10,
        "server {by_server}, alice {by_alice}"
    );
    // With the server unreachable, Direct members sync with each other.
    sim.partition(&[&["server"], &["owner", "alice", "bob", "carol"]])
        .unwrap();
    let direct = sim.post("alice", "general", "server is down").unwrap();
    sim.run(60);
    assert!(sim.store("bob").unwrap().contains(&direct));
    assert!(sim.store("owner").unwrap().contains(&direct));
    // Carol is not Direct: she never syncs with members, only the server.
    assert!(!sim.store("carol").unwrap().contains(&direct));
    let carol_from = &sim.sync("carol").unwrap().stats().fetched_from;
    assert!(carol_from.keys().all(|p| *p == server), "{carol_from:?}");
    sim.heal();
    settle(&mut sim);
    assert!(sim.store("carol").unwrap().contains(&direct));
}
