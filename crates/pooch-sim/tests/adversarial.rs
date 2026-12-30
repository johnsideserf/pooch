//! Named adversarial scenarios over the simulated network (threat model §6,
//! protocol outline §6), each with three or more nodes. Each checks the
//! outcome on every honest node after the network heals.
#![allow(clippy::unwrap_used)]

use pooch_auth::{ContentFlag, ContentReason, Reason};
use pooch_log::{EntryStatus, Invalid};
use pooch_sim::{Sim, SimBuilder};
use pooch_sync::ForkKind;
use pooch_transport_mem::Faults;
use pooch_wire::EntryId;
use pooch_wire::body::{Ban, Body, Message, Role as Rank};

const SETTLE: u64 = 4000;

fn settle(sim: &mut Sim) {
    if let Err(e) = sim.run_until_quiet(SETTLE) {
        panic!("{e}");
    }
    if let Err(e) = sim.check_converged() {
        panic!("{e}");
    }
}

fn status_everywhere(sim: &Sim, id: &EntryId) -> EntryStatus {
    let mut seen = None;
    for n in sim.honest_nodes() {
        let s = sim.store(&n).unwrap().status(id);
        assert!(s.is_some(), "{n} lacks {id:?}");
        if let Some(prev) = &seen {
            assert_eq!(prev, &s, "{n} disagrees on {id:?}");
        }
        seen = Some(s);
    }
    seen.flatten().unwrap()
}

fn concurrent_removal(s: EntryStatus) -> EntryId {
    match s {
        EntryStatus::Invalid(Invalid::Membership(Reason::ConcurrentRemoval(by))) => by,
        other => panic!("expected ConcurrentRemoval, got {other:?}"),
    }
}

/// A community of four people, all Direct, synced.
fn four(seed: u64) -> Sim {
    let mut sim = SimBuilder::new(seed)
        .member("alice", Rank::Admin)
        .member("bob", Rank::Admin)
        .member("carol", Rank::Member)
        .channel("general")
        .build();
    settle(&mut sim);
    sim
}

// ---------------------------------------------------------------------------
// §6.1 A removed admin backdates during a partition
// ---------------------------------------------------------------------------

#[test]
fn removed_admin_backdating_is_rejected_everywhere_after_heal() {
    let mut sim = four(11);
    let before: Vec<EntryId> = {
        let s = sim.store("alice").unwrap();
        s.heads(&s.community())
    };
    sim.partition(&[&["server", "owner", "bob"], &["alice", "carol"]])
        .unwrap();
    let demote = sim.set_role("owner", "alice", Rank::Member).unwrap();
    // Alice has not seen it: she bans carol and promotes nobody.
    let ban = sim.ban("alice", "carol").unwrap();
    sim.run(40);
    // Carol, on alice's side, sees herself banned for now.
    let carol_id = sim.identity("carol").unwrap();
    assert!(
        sim.store("carol")
            .unwrap()
            .membership()
            .state()
            .is_banned(&carol_id)
    );
    sim.heal();
    settle(&mut sim);
    // After the heal alice knows she was removed and forges another ban
    // that cites only heads from before her removal.
    let ts = sim.now();
    let community = sim.community();
    let target = sim.identity("bob").unwrap();
    let forged = sim.author_mut("alice").unwrap().sign(
        community,
        community,
        &Body::Ban(Ban {
            target,
            reason: None,
        }),
        &before,
        &[],
        ts,
    );
    sim.inject("alice", &forged).unwrap();
    settle(&mut sim);

    assert_eq!(status_everywhere(&sim, &demote), EntryStatus::Valid);
    assert_eq!(concurrent_removal(status_everywhere(&sim, &ban)), demote);
    assert_eq!(
        concurrent_removal(status_everywhere(&sim, &forged.id())),
        demote
    );
    for n in sim.honest_nodes() {
        let st = sim.store(&n).unwrap().membership().state();
        assert!(st.is_member(&carol_id), "{n}: carol stays");
        assert!(st.is_member(&target), "{n}: bob stays");
        assert_eq!(st.role(&sim.identity("alice").unwrap()), Some(Rank::Member));
    }
}

// ---------------------------------------------------------------------------
// §6.2 Equal-rank admins ban each other in two partitions
// ---------------------------------------------------------------------------

#[test]
fn mutual_bans_in_two_partitions_leave_both_pending_everywhere() {
    let mut sim = four(12);
    sim.partition(&[&["server", "alice", "carol"], &["owner", "bob"]])
        .unwrap();
    let ab = sim.ban("alice", "bob").unwrap();
    let ba = sim.ban("bob", "alice").unwrap();
    // Bob's other authority action in his partition is void too.
    let rename = sim.rename("bob", "general", "bobs-place").unwrap();
    sim.run(30);
    sim.heal();
    settle(&mut sim);

    assert_eq!(status_everywhere(&sim, &ab), EntryStatus::Contested);
    assert_eq!(status_everywhere(&sim, &ba), EntryStatus::Contested);
    assert_eq!(concurrent_removal(status_everywhere(&sim, &rename)), ab);
    let (alice, bob) = (sim.identity("alice").unwrap(), sim.identity("bob").unwrap());
    for n in sim.honest_nodes() {
        let st = sim.store(&n).unwrap().membership().state();
        assert_eq!(st.role(&alice), Some(Rank::Member), "{n}: alice lost admin");
        assert_eq!(st.role(&bob), Some(Rank::Member), "{n}: bob lost admin");
        assert!(st.has_pending(&alice) && st.has_pending(&bob), "{n}");
        assert_eq!(st.pending.len(), 2, "{n}: both bans wait for the owner");
    }

    // The owner reviews: bob's ban is upheld, alice is restored.
    sim.ban("owner", "bob").unwrap();
    sim.unban("owner", "alice").unwrap();
    sim.set_role("owner", "alice", Rank::Admin).unwrap();
    settle(&mut sim);
    for n in sim.honest_nodes() {
        let st = sim.store(&n).unwrap().membership().state();
        assert!(st.is_banned(&bob), "{n}");
        assert_eq!(st.role(&alice), Some(Rank::Admin), "{n}");
        assert!(st.pending.is_empty(), "{n}");
    }
}

// ---------------------------------------------------------------------------
// Rejoin after a ban
// ---------------------------------------------------------------------------

#[test]
fn rejoin_after_ban() {
    let mut sim = four(13);
    sim.partition(&[&["server", "owner", "alice"], &["bob", "carol"]])
        .unwrap();
    sim.ban("alice", "carol").unwrap();
    // Carol, not knowing, keeps chatting on her side. Her first post cites
    // only membership entries from before the ban, so the hash links can't
    // tell it from one sent before it (the spike-1 gap). Bob, on her side,
    // renames a channel; carol's next post cites that, which the ban had
    // not seen: provably concurrent.
    let before = sim.post("carol", "general", "anyone there?").unwrap();
    let rename = sim.rename("bob", "general", "hideout").unwrap();
    sim.run(30);
    assert!(sim.store("carol").unwrap().contains(&rename));
    let during = sim.post("carol", "general", "still here").unwrap();
    sim.run(30);
    sim.heal();
    settle(&mut sim);
    let carol = sim.identity("carol").unwrap();
    // Spike 8: the server (first in sequencer priority) saw both only
    // after it had stated the ban, so both are rejected everywhere: not
    // kept as valid, and not merely flagged.
    let seen_after = EntryStatus::Invalid(Invalid::SeenAfter(ContentReason::NotAMember));
    assert_eq!(status_everywhere(&sim, &before), seen_after);
    assert_eq!(status_everywhere(&sim, &during), seen_after);
    for n in sim.honest_nodes() {
        assert!(
            sim.store(&n)
                .unwrap()
                .membership()
                .state()
                .is_banned(&carol)
        );
    }
    // A banned member's new posts are refused by their own app. A modified
    // one sends them, and no server takes them.
    let refused = sim.post("carol", "general", "let me back");
    assert!(refused.is_err_and(|e| format!("{e:?}").contains("NeverCounted")));
    // Unban, re-add, and carol is back, on every node.
    sim.unban("owner", "carol").unwrap();
    sim.add_member("owner", "carol").unwrap();
    settle(&mut sim);
    let back = sim.post("carol", "general", "thanks").unwrap();
    settle(&mut sim);
    assert_eq!(status_everywhere(&sim, &back), EntryStatus::Valid);
    for n in sim.honest_nodes() {
        let st = sim.store(&n).unwrap().membership().state();
        assert_eq!(st.role(&carol), Some(Rank::Member), "{n}");
    }
}

// ---------------------------------------------------------------------------
// Split-brain merge
// ---------------------------------------------------------------------------

#[test]
fn split_brain_merge_is_deterministic() {
    let mut sim = SimBuilder::new(14)
        .member("alice", Rank::Admin)
        .member("bob", Rank::Admin)
        .member("carol", Rank::Member)
        .member("dave", Rank::Member)
        .agent("bot", "owner")
        .channel("general")
        .channel("dev")
        .build();
    settle(&mut sim);
    sim.set_faults(Faults {
        drop_per_mille: 50,
        dup_per_mille: 50,
        min_delay: 1,
        max_delay: 3,
    });
    sim.partition(&[
        &["server", "owner", "alice", "carol"],
        &["bob", "dave", "bot"],
    ])
    .unwrap();
    // Each side runs its own community for a while.
    sim.set_role("alice", "carol", Rank::Mod).unwrap();
    sim.set_role("bob", "dave", Rank::Mod).unwrap();
    sim.rename("alice", "general", "lobby").unwrap();
    sim.rename("bob", "general", "hall").unwrap();
    sim.ban("bob", "carol").unwrap();
    for i in 0..20 {
        let (a, b) = if i % 2 == 0 {
            ("alice", "dave")
        } else {
            ("carol", "bot")
        };
        sim.post(a, "general", &format!("left {i}")).unwrap();
        sim.post(b, "dev", &format!("right {i}")).unwrap();
        sim.run(2);
    }
    sim.heal();
    sim.set_faults(Faults::NONE);
    settle(&mut sim);

    // Merge order cannot matter: a store fed every entry in reverse ID
    // order (retrying until dependencies are in) reaches the same state.
    let all: Vec<_> = {
        let s = sim.store("server").unwrap();
        let mut ids: Vec<EntryId> = pooch_sim::Snapshot::of(s).statuses.into_keys().collect();
        ids.sort();
        ids.reverse();
        ids.into_iter()
            .map(|id| s.get(&id).unwrap().clone())
            .collect()
    };
    let mut fresh = pooch_log::CommunityStore::new(sim.genesis().bytes()).unwrap();
    let mut left = all.clone();
    while !left.is_empty() {
        let before = left.len();
        left.retain(|e| fresh.insert_signed(e.clone()).is_err());
        assert!(left.len() < before, "stuck merging");
    }
    // Spike 8: and the server's kept heads statements, in reverse order.
    let mut statements: Vec<_> = sim.store("server").unwrap().statements().cloned().collect();
    statements.sort_by_key(|s| std::cmp::Reverse(s.id()));
    for s in statements {
        fresh.add_statement(s);
    }
    assert_eq!(
        pooch_sim::Snapshot::of(&fresh),
        sim.snapshot("server").unwrap()
    );
    let st = sim.store("carol").unwrap().membership().state();
    assert_eq!(st.channels.len(), 2);
    // Spike 8: carol's chat the server saw before it saw bob's ban of her
    // is kept with the label; what it saw only after is rejected.
    let snap = sim.snapshot("server").unwrap();
    let count = |want: &EntryStatus| snap.statuses.values().filter(|s| *s == want).count();
    assert!(count(&EntryStatus::Flagged(ContentFlag::ConcurrentWithRemoval)) > 0);
    let rejected = EntryStatus::Invalid(Invalid::SeenAfter(ContentReason::NotAMember));
    assert!(count(&rejected) > 0);
    assert!(snap.pending().is_empty());
}

// ---------------------------------------------------------------------------
// Equivocation by a device, shown to different peers
// ---------------------------------------------------------------------------

#[test]
fn equivocation_proof_reaches_everyone() {
    let mut sim = four(15);
    sim.partition(&[&["server", "owner", "bob"], &["carol"], &["alice"]])
        .unwrap();
    let (community, general) = (sim.community(), sim.channel("general").unwrap());
    let (parents, auth) = {
        let s = sim.store("alice").unwrap();
        (s.heads(&general), s.heads(&community))
    };
    let ts = sim.now();
    let author = sim.author_mut("alice").unwrap();
    let seq = author.next_seq();
    let say = |text: &str| {
        Body::Message(Message {
            text: text.into(),
            ..Message::default()
        })
    };
    let one = author.sign_with_seq(seq, community, general, &say("to bob"), &parents, &auth, ts);
    let two = author.sign_with_seq(
        seq,
        community,
        general,
        &say("to carol"),
        &parents,
        &auth,
        ts,
    );
    sim.inject("bob", &one).unwrap();
    sim.inject("carol", &two).unwrap();
    sim.run(30);
    sim.heal();
    settle(&mut sim);
    let device = sim.author_mut("alice").unwrap().key().public();
    for n in sim.honest_nodes() {
        let snap = sim.snapshot(&n).unwrap();
        assert!(
            snap.equivocations.contains(&(device, seq)),
            "{n} has no proof"
        );
        assert!(snap.statuses.contains_key(&one.id()) && snap.statuses.contains_key(&two.id()));
    }
}

// ---------------------------------------------------------------------------
// The server forks its view
// ---------------------------------------------------------------------------

fn forked_server(seed: u64, jump: u64) -> Sim {
    let mut sim = four(seed);
    sim.run(10);
    sim.fork_server(&[&["owner", "alice"], &["bob", "carol"]], &[0, jump])
        .unwrap();
    for i in 0..6 {
        sim.post("alice", "general", &format!("a{i}")).unwrap();
        sim.post("bob", "general", &format!("b{i}")).unwrap();
        sim.run(5);
    }
    sim.run(200);
    sim
}

fn assert_everyone_has_proof(sim: &Sim, want: fn(&ForkKind) -> bool) {
    let key = sim.server_key();
    for n in ["owner", "alice", "bob", "carol"] {
        let proofs = sim.fork_proofs(n).unwrap();
        assert!(!proofs.is_empty(), "{n} has no fork proof");
        for p in &proofs {
            assert!(want(&p.kind), "{n}: unexpected {:?}", p.kind);
            assert!(p.earlier.verify() && p.later.verify());
            assert!(p.earlier.device == key && p.later.device == key);
        }
    }
}

#[test]
fn server_signing_two_views_with_one_seq_is_caught() {
    let sim = forked_server(16, 0);
    assert_everyone_has_proof(&sim, |k| *k == ForkKind::SameSeq);
    for n in ["owner", "alice", "bob", "carol"] {
        let p = &sim.fork_proofs(n).unwrap()[0];
        assert_eq!(p.earlier.seq, p.later.seq);
        assert_ne!(p.earlier.logs, p.later.logs);
    }
}

#[test]
fn server_hiding_entries_behind_a_higher_seq_is_caught() {
    let sim = forked_server(17, 1000);
    assert_everyone_has_proof(&sim, |k| matches!(k, ForkKind::Rollback { .. }));
}

#[test]
fn honest_server_is_never_accused() {
    // The same traffic as the fork tests, plus crashes, with an honest
    // server: no proofs anywhere.
    let mut sim = four(18);
    for i in 0..6 {
        sim.post("alice", "general", &format!("a{i}")).unwrap();
        sim.post("bob", "general", &format!("b{i}")).unwrap();
        if i == 3 {
            sim.crash("server", true).unwrap();
            sim.crash("carol", false).unwrap();
        }
        if i == 4 {
            sim.restart("server").unwrap();
            sim.restart("carol").unwrap();
        }
        sim.run(5);
    }
    settle(&mut sim);
    for n in sim.honest_nodes() {
        assert!(sim.fork_proofs(&n).unwrap().is_empty(), "{n}");
    }
    assert!(sim.sync("server").unwrap().stats().statements_signed > 1);
}
