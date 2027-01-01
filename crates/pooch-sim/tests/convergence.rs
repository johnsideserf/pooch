//! Convergence: random communities, random scripts, random faults. After
//! healing, every honest node holds the same entries, statuses, membership
//! state and equivocation proofs.
#![allow(clippy::unwrap_used)]

use pooch_sim::scenario::random_run;
use pooch_sim::{SeedGuard, SimBuilder, seeds};
use pooch_transport::MAX_FRAME;
use pooch_wire::body::Role as Rank;

#[test]
fn backfill_from_server() {
    let mut sim = SimBuilder::new(1)
        .member("alice", Rank::Admin)
        .member("bob", Rank::Member)
        .channel("general")
        .build();
    let ticks = sim.run_until_quiet(2000).unwrap();
    sim.check_converged().unwrap();
    let setup = sim.setup_history().len();
    for n in sim.honest_nodes() {
        assert_eq!(sim.store(&n).unwrap().len(), setup, "{n}");
    }
    sim.post("alice", "general", "hi").unwrap();
    sim.post("bob", "general", "hello").unwrap();
    sim.run_until_quiet(2000).unwrap();
    sim.check_converged().unwrap();
    assert_eq!(sim.store("server").unwrap().len(), setup + 2);
    // Every node reached a frame-sized backfill quickly.
    assert!(ticks < 200, "took {ticks} ticks");
    for n in sim.honest_nodes() {
        assert!(sim.sync(&n).unwrap().stats().largest_frame_sent <= MAX_FRAME);
    }
}

#[test]
fn random_scenarios_converge() {
    let list = seeds(0xC0FFEE, 24);
    let (mut written, mut dropped, mut dups, mut partitions, mut crashes, mut lossy) =
        (0, 0, 0, 0, 0, 0);
    for seed in &list {
        let _g = SeedGuard::new("convergence::random_scenarios_converge", *seed);
        let run = random_run(*seed, 60);
        if let Err(e) = &run.quiet {
            panic!("{e}");
        }
        if let Err(e) = run.sim.check_converged() {
            panic!("{e}");
        }
        // Everyone is back up, so everyone is checked.
        assert_eq!(run.sim.honest_nodes().len(), run.sim.names().len());
        // Nobody here is dishonest, so nothing is held back or refused,
        // and nobody is at a limit.
        let door = run.sim.sync("server").unwrap().stats();
        assert_eq!(door.kept_out, 0, "seed {seed}");
        let server = run.sim.store("server").unwrap().len();
        written += server - run.sim.setup_history().len();
        let stats = run.sim.net().stats();
        dropped += stats.frames_dropped;
        dups += stats.frames_duplicated;
        assert!(stats.largest_frame_delivered <= MAX_FRAME);
        for line in run.sim.trace() {
            partitions += usize::from(line.contains(" partition "));
            crashes += usize::from(line.contains(" crash "));
            lossy += usize::from(line.contains("keep=false"));
        }
    }
    eprintln!(
        "{} runs: {written} entries written, {dropped} frames dropped, {dups} duplicated, \
         {partitions} partitions, {crashes} crashes ({lossy} losing state)",
        list.len()
    );
    // The script really exercised the network (not checked when replaying
    // a single seed).
    if list.len() >= 8 {
        assert!(written > 0 && dropped > 0 && dups > 0);
        assert!(partitions > 0 && crashes > 0 && lossy > 0);
    }
}

/// Frames were lost while the two sides differed for a while. Once they
/// arrive again, the next rounds make up for it: nobody waits longer because
/// it took long before.
#[test]
fn what_was_lost_for_a_while_arrives_soon_after() {
    let run = random_run(0xbfc3_f3f9_bf98_1754, 60);
    run.quiet.unwrap();
    run.sim.check_converged().unwrap();
}

#[test]
fn same_seed_same_run() {
    let a = random_run(0xDE7E, 60);
    let b = random_run(0xDE7E, 60);
    assert_eq!(a.sim.trace(), b.sim.trace());
    assert_eq!(a.sim.now(), b.sim.now());
    assert_eq!(a.sim.net().stats(), b.sim.net().stats());
    for n in a.sim.names() {
        assert_eq!(a.sim.snapshot(&n).unwrap(), b.sim.snapshot(&n).unwrap());
        assert_eq!(
            a.sim.sync(&n).unwrap().stats(),
            b.sim.sync(&n).unwrap().stats()
        );
    }
}
