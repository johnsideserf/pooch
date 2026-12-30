//! Spike 8: anchoring over the simulated network. Each scenario checks the
//! outcome on every honest node once the network has healed and gone
//! quiet: the same statuses everywhere (the sim's convergence check covers
//! statuses, pending included, and forked statement chains), and the
//! verdict the rules give.
#![allow(clippy::unwrap_used)]

use std::collections::BTreeSet;

use pooch_auth::{ContentFlag, ContentReason};
use pooch_log::{CommunityStore, EntryStatus, Invalid, StatementFork, StatementForkKind};
use pooch_sim::scenario::random_run;
use pooch_sim::{SeedGuard, Sim, SimBuilder, seeds};
use pooch_wire::EntryId;
use pooch_wire::Hash;
use pooch_wire::body::Role as Rank;
use pooch_wire::statement::HeadsStatement;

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

fn seen_after(r: ContentReason) -> EntryStatus {
    EntryStatus::Invalid(Invalid::SeenAfter(r))
}

fn nothing_pending(sim: &Sim) {
    for n in sim.honest_nodes() {
        let p = sim.snapshot(&n).unwrap().pending();
        assert!(p.is_empty(), "{n}: {} entries still pending", p.len());
    }
}

/// Membership and channel heads as `name` holds them now.
fn heads_at(sim: &Sim, name: &str, channel: &str) -> (Vec<EntryId>, Vec<EntryId>) {
    let s = sim.store(name).unwrap();
    let ch = sim.channel(channel).unwrap();
    (s.heads(&s.community()), s.heads(&ch))
}

/// The owner, an admin, a member and the owner's agent, all synced.
fn with_agent(seed: u64) -> Sim {
    let mut sim = SimBuilder::new(seed)
        .member("alice", Rank::Admin)
        .member("carol", Rank::Member)
        .agent("bot", "owner")
        .channel("general")
        .build();
    settle(&mut sim);
    sim
}

/// How the stopped actor's backdated post reaches the community.
#[derive(Clone, Copy, Debug)]
enum Delivery {
    /// Straight to the server, long after the stop.
    Direct,
    /// To a member cut off from the server who hasn't seen the stop yet.
    BehindAPartition,
    /// To an admin cut off with the actor, who sequences meanwhile and
    /// states the post before the stop it hasn't seen.
    ToASequencingAdmin,
}

const DELIVERIES: [Delivery; 3] = [
    Delivery::Direct,
    Delivery::BehindAPartition,
    Delivery::ToASequencingAdmin,
];

/// `actor` is stopped by `stop`; it then signs a post citing only heads
/// from before the stop, delivered as `how`. Returns (an honest post by
/// the actor from before the stop, the backdated post).
fn backdate_after_stop(
    sim: &mut Sim,
    actor: &str,
    how: Delivery,
    stop: impl FnOnce(&mut Sim) -> EntryId,
) -> (EntryId, EntryId) {
    let honest = sim.post(actor, "general", "before the stop").unwrap();
    settle(sim);
    let (auth, parents) = heads_at(sim, actor, "general");
    let hold = match how {
        Delivery::Direct => None,
        Delivery::BehindAPartition => Some("carol"),
        Delivery::ToASequencingAdmin => Some("alice"),
    };
    if let Some(h) = hold {
        let rest: Vec<&str> = ["server", "owner", "alice", "carol"]
            .into_iter()
            .filter(|n| *n != h)
            .collect();
        sim.partition(&[&rest, &[h, actor]]).unwrap();
    }
    stop(sim);
    sim.run(40);
    let late = sim
        .post_citing(actor, "general", "backdated", &auth, &parents)
        .unwrap();
    sim.inject(hold.unwrap_or("server"), &late).unwrap();
    // Long enough for a cut-off admin to sequence the post.
    sim.run(60);
    if let Delivery::ToASequencingAdmin = how {
        // Alice stated the post before a stop she hadn't seen: her chain
        // alone would call it "before".
        let alice = sim.store("alice").unwrap();
        let stated = alice.statements().any(|s| {
            s.signer == sim.identity("alice").unwrap() && !s.heads_of(&late.entry().log).is_empty()
        });
        assert!(stated, "alice stated the backdated post");
    }
    sim.heal();
    settle(sim);
    (honest, late.id())
}

/// The honest post stays valid, the backdated one is rejected for `why`
/// on every node, and nothing is left pending.
fn verdicts(sim: &Sim, how: Delivery, honest: EntryId, late: EntryId, why: ContentReason) {
    let valid = status_everywhere(sim, &honest);
    assert_eq!(valid, EntryStatus::Valid, "{how:?}");
    assert_eq!(status_everywhere(sim, &late), seen_after(why), "{how:?}");
    nothing_pending(sim);
}

#[test]
fn a_paused_agents_backdated_post_is_rejected_in_any_order() {
    for (k, how) in DELIVERIES.into_iter().enumerate() {
        let mut sim = with_agent(0x8100 + k as u64);
        let (honest, late) = backdate_after_stop(&mut sim, "bot", how, |s| {
            s.pause_agent("owner", "bot", true).unwrap()
        });
        verdicts(&sim, how, honest, late, ContentReason::AgentPaused);
        // The post never shows.
        let general = sim.channel("general").unwrap();
        for n in sim.honest_nodes() {
            let v = sim.store(&n).unwrap().channel_view(&general).unwrap();
            assert!(v.messages.iter().all(|m| m.id != late), "{n}: {how:?}");
        }
    }
}

#[test]
fn a_muted_agents_backdated_post_is_rejected_in_any_order() {
    for (k, how) in DELIVERIES.into_iter().enumerate() {
        let mut sim = with_agent(0x8200 + k as u64);
        let (honest, late) = backdate_after_stop(&mut sim, "bot", how, |s| {
            s.mute_agent("owner", "bot", true).unwrap()
        });
        verdicts(&sim, how, honest, late, ContentReason::AgentMuted);
    }
}

#[test]
fn a_stolen_devices_backdated_post_is_rejected_in_any_order() {
    for (k, how) in DELIVERIES.into_iter().enumerate() {
        let mut sim = SimBuilder::new(0x8300 + k as u64)
            .member("alice", Rank::Admin)
            .member("carol", Rank::Member)
            .member("dave", Rank::Member)
            .device("phone", "dave")
            .channel("general")
            .build();
        settle(&mut sim);
        let (honest, late) = backdate_after_stop(&mut sim, "phone", how, |s| {
            s.revoke_device("dave", "phone").unwrap()
        });
        verdicts(&sim, how, honest, late, ContentReason::DeviceNotValid);
    }
}

#[test]
fn a_removed_members_backdated_chat_is_rejected() {
    for (k, how) in DELIVERIES.into_iter().enumerate() {
        let mut sim = SimBuilder::new(0x8400 + k as u64)
            .member("alice", Rank::Admin)
            .member("carol", Rank::Member)
            .member("eve", Rank::Member)
            .channel("general")
            .build();
        settle(&mut sim);
        let (honest, late) =
            backdate_after_stop(&mut sim, "eve", how, |s| s.ban("owner", "eve").unwrap());
        verdicts(&sim, how, honest, late, ContentReason::NotAMember);
    }
}

#[test]
fn chat_seen_before_a_concurrent_ban_keeps_its_label() {
    // Alice bans carol while cut off from everyone. Meanwhile carol, with
    // the server, chats after a rename the ban never saw: provably
    // concurrent with the ban, and seen by the community before it.
    let mut sim = SimBuilder::new(0x8500)
        .member("alice", Rank::Admin)
        .member("bob", Rank::Admin)
        .member("carol", Rank::Member)
        .channel("general")
        .build();
    settle(&mut sim);
    sim.partition(&[&["alice"], &["server", "owner", "bob", "carol"]])
        .unwrap();
    let ban = sim.ban("alice", "carol").unwrap();
    sim.rename("bob", "general", "lobby").unwrap();
    sim.run(20);
    let during = sim.post("carol", "general", "hello").unwrap();
    sim.run(40);
    sim.heal();
    settle(&mut sim);
    assert_eq!(
        status_everywhere(&sim, &during),
        EntryStatus::Flagged(ContentFlag::ConcurrentWithRemoval)
    );
    // The server is the one that decided, though alice stated her side.
    let store = sim.store("owner").unwrap();
    assert_eq!(
        store.anchor_side(&ban, &during),
        Some(pooch_log::Side::Before)
    );
    nothing_pending(&sim);
    // Anything carol writes now is refused as before, by her own app first.
    let after = sim.post("carol", "general", "still me");
    assert!(after.is_err_and(|e| format!("{e:?}").contains("NeverCounted")));
}

#[test]
fn a_genuine_offline_post_delivered_after_a_pause_is_rejected() {
    // The trade-off: the bot writes while offline, honestly, before it is
    // paused; it reconnects only after the pause was stated. Nothing tells
    // this apart from a backdated post, so it is rejected too.
    let mut sim = with_agent(0x8600);
    sim.partition(&[&["server", "owner", "alice", "carol"], &["bot"]])
        .unwrap();
    let offline = sim.post("bot", "general", "written offline").unwrap();
    sim.run(5);
    sim.pause_agent("owner", "bot", true).unwrap();
    sim.run(40);
    sim.heal();
    settle(&mut sim);
    assert_eq!(
        status_everywhere(&sim, &offline),
        seen_after(ContentReason::AgentPaused)
    );
    nothing_pending(&sim);
}

#[test]
fn a_split_brain_with_two_sequencers_converges_on_the_servers_order() {
    let mut sim = SimBuilder::new(0x8700)
        .member("alice", Rank::Admin)
        .backup_server("backup")
        .member("carol", Rank::Member)
        .agent("bot", "owner")
        .channel("general")
        .build();
    settle(&mut sim);
    sim.partition(&[&["server", "owner", "alice"], &["backup", "carol", "bot"]])
        .unwrap();
    // The owner pauses the bot on the server's side; on the other side the
    // bot keeps posting, and the backup states what it sees.
    sim.pause_agent("owner", "bot", true).unwrap();
    let mut posts = Vec::new();
    for i in 0..4 {
        posts.push(sim.post("bot", "general", &format!("split {i}")).unwrap());
        sim.run(10);
    }
    sim.run(40);
    assert!(
        sim.sync("backup").unwrap().stats().statements_signed > 0,
        "the backup sequenced while cut off"
    );
    sim.heal();
    settle(&mut sim);
    for p in &posts {
        assert_eq!(
            status_everywhere(&sim, p),
            seen_after(ContentReason::AgentPaused)
        );
    }
    nothing_pending(&sim);
    for n in sim.honest_nodes() {
        assert!(sim.snapshot(&n).unwrap().forked_chains.is_empty(), "{n}");
    }
}

#[test]
fn the_backup_sequences_while_the_primary_is_down() {
    let mut sim = SimBuilder::new(0x8800)
        .member("alice", Rank::Admin)
        .backup_server("backup")
        .agent("bot", "owner")
        .channel("general")
        .build();
    settle(&mut sim);
    let (auth, parents) = heads_at(&sim, "bot", "general");
    sim.crash("server", true).unwrap();
    sim.pause_agent("owner", "bot", true).unwrap();
    sim.run(60);
    let late = sim
        .post_citing("bot", "general", "backdated", &auth, &parents)
        .unwrap();
    sim.inject("bot", &late).unwrap();
    settle(&mut sim);
    // Decided by the backup's statements alone.
    assert_eq!(
        status_everywhere(&sim, &late.id()),
        seen_after(ContentReason::AgentPaused)
    );
    nothing_pending(&sim);
    // The server comes back and states the pause and the post at once (a
    // tie), so the backup's order still decides.
    sim.restart("server").unwrap();
    settle(&mut sim);
    assert_eq!(
        status_everywhere(&sim, &late.id()),
        seen_after(ContentReason::AgentPaused)
    );
    nothing_pending(&sim);
}

#[test]
fn without_servers_the_admins_sequence() {
    let mut sim = SimBuilder::new(0x8900)
        .without_server()
        .member("alice", Rank::Admin)
        .member("carol", Rank::Member)
        .agent("bot", "owner")
        .channel("general")
        .build();
    settle(&mut sim);
    let (auth, parents) = heads_at(&sim, "bot", "general");
    sim.pause_agent("owner", "bot", true).unwrap();
    sim.run(40);
    let late = sim
        .post_citing("bot", "general", "backdated", &auth, &parents)
        .unwrap();
    sim.inject("carol", &late).unwrap();
    settle(&mut sim);
    assert_eq!(
        status_everywhere(&sim, &late.id()),
        seen_after(ContentReason::AgentPaused)
    );
    nothing_pending(&sim);
    for n in ["owner", "alice"] {
        assert!(sim.sync(n).unwrap().stats().statements_signed > 0, "{n}");
    }
    // Members and agents never sign.
    for n in ["carol", "bot"] {
        assert_eq!(sim.sync(n).unwrap().stats().statements_signed, 0, "{n}");
    }
}

#[test]
fn an_equivocating_servers_chain_decides_nothing() {
    let mut sim = with_agent(0x8a00);
    let (auth, parents) = heads_at(&sim, "bot", "general");
    sim.fork_server(&[&["owner", "alice"], &["carol", "bot"]], &[0, 0])
        .unwrap();
    for i in 0..4 {
        sim.post("alice", "general", &format!("a{i}")).unwrap();
        sim.post("carol", "general", &format!("c{i}")).unwrap();
        sim.run(5);
    }
    sim.pause_agent("owner", "bot", true).unwrap();
    sim.run(40);
    let late = sim
        .post_citing("bot", "general", "backdated", &auth, &parents)
        .unwrap();
    sim.inject("bot", &late).unwrap();
    settle(&mut sim);
    let server = sim.server_key();
    for n in sim.honest_nodes() {
        let snap = sim.snapshot(&n).unwrap();
        assert!(
            snap.forked_chains.iter().any(|c| c.1 == server),
            "{n}: the server's fork is surfaced"
        );
        assert!(!sim.fork_proofs(&n).unwrap().is_empty(), "{n}");
    }
    // Decided by the owner's and alice's statements, not the forked ones.
    assert_eq!(
        status_everywhere(&sim, &late.id()),
        seen_after(ContentReason::AgentPaused)
    );
    nothing_pending(&sim);
}

#[test]
fn statements_survive_a_restart_without_state() {
    // A member that loses its store gets the statements back by sync and
    // reaches the same verdicts; an admin that lost its store does not
    // sign over its own chain (no fork is surfaced).
    let mut sim = with_agent(0x8b00);
    let (auth, parents) = heads_at(&sim, "bot", "general");
    sim.pause_agent("owner", "bot", true).unwrap();
    sim.run(40);
    let late = sim
        .post_citing("bot", "general", "backdated", &auth, &parents)
        .unwrap();
    sim.inject("bot", &late).unwrap();
    settle(&mut sim);
    let want = seen_after(ContentReason::AgentPaused);
    assert_eq!(status_everywhere(&sim, &late.id()), want);
    for n in ["carol", "alice"] {
        sim.crash(n, false).unwrap();
    }
    sim.crash("server", true).unwrap();
    sim.run(30);
    for n in ["carol", "alice", "server"] {
        sim.restart(n).unwrap();
    }
    settle(&mut sim);
    assert_eq!(status_everywhere(&sim, &late.id()), want);
    nothing_pending(&sim);
    for n in sim.honest_nodes() {
        assert!(sim.snapshot(&n).unwrap().forked_chains.is_empty(), "{n}");
    }
}

/// Random communities and scripts (posts, bans, role changes, agent
/// pauses and mutes, backdated posts, partitions, crashes with and
/// without state, frame faults): once healed and quiet, every honest node
/// accepts the same entries and holds the same pending ones, and nothing
/// is left pending, except where a signer lost what only it had.
/// `PROPTEST_CASES` sets the number of runs.
#[test]
fn random_runs_agree_on_accepted_and_pending() {
    let list = seeds(0xA9C40, 16);
    let (mut seen_after_total, mut stops, mut beyond_repair) = (0, 0, 0);
    for seed in &list {
        let _g = SeedGuard::new(
            "anchoring::random_runs_agree_on_accepted_and_pending",
            *seed,
        );
        let run = random_run(*seed, 80);
        if let Err(e) = &run.quiet {
            panic!("{e}");
        }
        if let Err(e) = run.sim.check_converged() {
            panic!("{e}");
        }
        let honest = run.sim.honest_nodes();
        let first = run.sim.snapshot(&honest[0]).unwrap();
        for n in &honest[1..] {
            let s = run.sim.snapshot(n).unwrap();
            assert_eq!(s.accepted(), first.accepted(), "seed {seed:#x}: {n}");
            assert_eq!(s.pending(), first.pending(), "seed {seed:#x}: {n}");
            // Nobody here has a modified app: nobody's list is refused.
            let forks = run.sim.store(n).unwrap().statement_forks();
            let refused = |f: &StatementFork| matches!(f.kind, StatementForkKind::NotHeads { .. });
            assert!(!forks.iter().any(refused), "seed {seed:#x}: {n}");
        }
        // One thing can't be healed: a node stated something, and then
        // everybody who had the entry, or the statement before, lost their
        // store. Nobody can ever tell what that chain covers (spike 8,
        // gaps). It explains what is pending only if every missing head is
        // of that kind, and nothing is pending without the chains of those
        // nodes.
        let s = run.sim.store("server").unwrap();
        let missing = |st: &HeadsStatement| {
            let all = st.logs.iter().flat_map(|l| l.heads.clone());
            all.filter(|h| !s.contains(h)).collect::<Vec<_>>()
        };
        let mut explained = true;
        let mut gone = BTreeSet::new();
        for st in s.statements() {
            for h in missing(st) {
                explained &= run.sim.both_lost(&st.device, &h);
                gone.insert(st.device);
            }
            // The same for a statement that only its signer had.
            let held = |p: &Hash| {
                let mut all = honest.iter();
                all.any(|n| run.sim.store(n).unwrap().has_statement(p))
            };
            if st.prev.is_some_and(|p| !held(&p)) && run.sim.lost_store(&st.device) {
                gone.insert(st.device);
            }
        }
        if !first.pending().is_empty() {
            let genesis = s.get(&s.community()).unwrap().bytes();
            let mut without = CommunityStore::new(genesis).unwrap();
            let logs = s.content_logs().into_iter().map(|l| l.id(s.community()));
            let logs: Vec<_> = std::iter::once(s.community()).chain(logs).collect();
            // (Twice: a thread can come before the message it is about.)
            for log in logs.iter().chain(&logs) {
                for id in s.display_order(log).unwrap() {
                    let _ = without.insert(s.get(&id).unwrap().bytes());
                }
            }
            for st in s.statements().filter(|st| !gone.contains(&st.device)) {
                without.add_statement(st.clone());
            }
            let still = first.pending();
            let still = still.iter().filter(|id| {
                let now = without.status(id);
                now.is_none_or(|now| now == EntryStatus::Pending)
            });
            let still = still.count();
            assert!(
                explained && !gone.is_empty() && still == 0,
                "seed {seed:#x}: {} pending after heal, {} chains name lost things \
                 (gone for good: {explained}), {still} pending without those",
                first.pending().len(),
                gone.len()
            );
            beyond_repair += 1;
        }
        seen_after_total += first
            .statuses
            .values()
            .filter(|s| matches!(s, EntryStatus::Invalid(Invalid::SeenAfter(_))))
            .count();
        stops += run
            .sim
            .trace()
            .iter()
            .filter(|l| l.contains("agent_control") && l.contains("=true"))
            .count();
    }
    eprintln!(
        "{} runs: {seen_after_total} entries rejected as seen after a cut-off, {stops} agent stops, {beyond_repair} with something pending for good",
        list.len()
    );
    assert!(beyond_repair <= 1 + list.len() / 500, "that is rare");
    if list.len() >= 8 {
        assert!(seen_after_total > 0 && stops > 0);
    }
}
