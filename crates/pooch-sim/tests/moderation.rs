//! Spike 10, property test: random moderation (removals, bans, unbans,
//! returns, role changes, by anyone about anyone, allowed or not) during
//! partitions, frame faults and crashes, with real MLS.
//!
//! Checked after healing, each run:
//!
//! - every honest node agrees on every entry, status, role and group;
//! - someone only outsiders and ordinary members ever vouched for never
//!   gets in, and never opens a single message;
//! - what the owner last decided about someone, while cut off from
//!   everyone else, holds whatever the others did meanwhile;
//! - whoever ends up outside can't open what is said from then on, and
//!   everyone inside can.
//!
//! See docs/poc/spike-10.md.

#![allow(clippy::unwrap_used)]

use std::collections::BTreeSet;

use pooch_auth::agent_access;
use pooch_log::EntryStatus;
use pooch_sim::{SeedGuard, Sim, SimBuilder, SimError, cases, seeds};
use pooch_transport_mem::{Faults, SimRng};
use pooch_wire::body::Role;
use pooch_wire::{EntryId, Kind};

const SETTLE: u64 = 4000;

fn settle(sim: &mut Sim) {
    if let Err(e) = sim.run_until_quiet(SETTLE) {
        panic!("{e}");
    }
    for r in [sim.check_converged(), sim.check_groups()] {
        if let Err(e) = r {
            panic!("{e}");
        }
    }
}

fn split(sim: &mut Sim, rng: &mut SimRng) {
    let names = sim.names();
    let mut groups: Vec<Vec<&str>> = vec![Vec::new(); 2 + rng.index(2)];
    let n = groups.len();
    for name in &names {
        groups[rng.index(n)].push(name);
    }
    let refs: Vec<&[&str]> = groups.iter().map(Vec::as_slice).collect();
    let _ = sim.partition(&refs);
}

/// One random act by `who` about `target`. Whether it is allowed is for
/// the rules to say.
fn moderate(sim: &mut Sim, rng: &mut SimRng, who: &str, target: &str) {
    let role = [Role::Member, Role::Mod, Role::Admin][rng.index(3)];
    let _ = match rng.below(6) {
        0 => sim.remove(who, target),
        1 => sim.ban(who, target),
        2 => sim.unban(who, target),
        3 => sim.add_member(who, target),
        _ => sim.set_role(who, target, role),
    };
}

struct Seen {
    /// The owner's target was out already.
    was_out: bool,
    out: usize,
    back: usize,
    held: usize,
    declared: usize,
}

/// `voids`: the owner also declares bans, removals and demotions void now
/// and then (and others try to).
fn run(seed: u64, voids: bool) -> Seen {
    let mut rng = SimRng::new(seed);
    let mut voids = voids.then(|| SimRng::new(seed ^ 0x7e57));
    let mut declared = 0;
    let mut b = SimBuilder::new(seed).mls().mls_delay(3000);
    // People who may get any role, and "plain", who never does.
    let mut team = vec!["owner".to_string()];
    for i in 0..3 + rng.index(2) {
        let name = format!("m{i}");
        let role = [Role::Member, Role::Mod, Role::Admin][rng.index(3)];
        b = b.member(&name, role);
        team.push(name);
    }
    b = b
        .member("plain", Role::Member)
        .member("stranger", Role::Member)
        .pending("stranger")
        .agent("bot", "m0");
    let mut sim = b.build();
    let members = team[1..].to_vec();
    let mut returned = 0;

    for _ in 0..34 {
        let who = team[rng.index(team.len())].clone();
        match rng.below(100) {
            0..=19 => {
                let _ = sim.post(&who, "general", &format!("{who} at {}", sim.now()));
            }
            20..=49 => {
                let target = members[rng.index(members.len())].clone();
                moderate(&mut sim, &mut rng, &who, &target);
                // (With dice of its own, so that old seeds stay as they were.)
                if let Some(d) = voids.as_mut()
                    && d.index(4) == 0
                {
                    let by = if d.index(6) == 0 { &who } else { "owner" };
                    declared += usize::from(sim.void(by, &target).is_ok());
                }
            }
            // The stranger and "plain" try to let the stranger in, and to
            // put others out; the bot has a go too.
            50..=59 => {
                let by = ["stranger", "plain", "bot"][rng.index(3)];
                let _ = match rng.below(3) {
                    0 => sim.add_member(by, "stranger"),
                    1 => sim.set_role(by, "stranger", Role::Admin),
                    _ => {
                        let target = team[rng.index(team.len())].clone();
                        sim.ban(by, &target)
                    }
                };
            }
            60..=66 => split(&mut sim, &mut rng),
            67..=73 => sim.heal(),
            74..=76 => sim.set_faults(Faults {
                drop_per_mille: rng.below(100) as u32,
                dup_per_mille: rng.below(50) as u32,
                min_delay: 1,
                max_delay: 1 + rng.below(3),
            }),
            77..=79 => {
                if sim.node(&who).is_ok_and(|n| n.is_up()) {
                    let _ = sim.crash(&who, rng.chance(500));
                }
            }
            80..=84 => {
                if sim.node(&who).is_ok_and(|n| !n.is_up()) {
                    let _ = sim.restart(&who);
                }
            }
            _ => sim.run(1 + rng.below(15)),
        }
        sim.step();
    }

    // The owner alone, and everyone else: the owner puts someone out while
    // the others do all they can for them.
    sim.heal();
    sim.set_faults(Faults::NONE);
    for n in sim.names() {
        if sim.node(&n).is_ok_and(|x| !x.is_up()) {
            let _ = sim.restart(&n);
        }
    }
    settle(&mut sim);
    let target = members[rng.index(members.len())].clone();
    let others = sim.names();
    let others: Vec<&str> = others
        .iter()
        .map(String::as_str)
        .filter(|n| *n != "owner")
        .collect();
    let id = sim.identity(&target).unwrap();
    // A second ban is refused, and the first may be lifted by others: ban
    // someone who isn't banned yet.
    let state = sim.store("owner").unwrap().membership().state();
    if state.is_banned(&id) {
        sim.unban("owner", &target).unwrap();
        settle(&mut sim);
    }
    sim.partition(&[&["owner"], &others]).unwrap();
    sim.run(5);
    let state = sim.store("owner").unwrap().membership().state();
    let was_out = !state.is_member(&id);
    let ban = rng.chance(500);
    let put_out = if ban {
        sim.ban("owner", &target)
    } else {
        sim.remove("owner", &target)
    };
    if was_out && !ban {
        // Nothing to remove, so the owner's app signs nothing, and the
        // others may let them back in.
        assert!(matches!(put_out, Err(SimError::NotAllowed)));
    }
    for _ in 0..4 {
        let who = members[rng.index(members.len())].clone();
        moderate(&mut sim, &mut rng, &who, &target);
        sim.run(rng.below(10));
    }
    sim.heal();
    settle(&mut sim);
    let state = sim.store("server").unwrap().membership().state();
    let store = sim.store("server").unwrap();
    let status = put_out.ok().and_then(|e| store.status(&e));
    if ban {
        assert_eq!(status, Some(EntryStatus::Valid), "{target}'s ban");
        assert!(state.is_banned(&id), "{target}: was out {was_out}");
    } else if !was_out {
        assert!(!state.is_member(&id), "{target}: {status:?}");
    }
    // Sometimes they come back, the proper way.
    let was_in = state.is_member(&id);
    if rng.chance(500) {
        if state.is_banned(&id) {
            sim.unban("owner", &target).unwrap();
        }
        if !state.is_member(&id) {
            sim.add_member("owner", &target).unwrap();
        }
        settle(&mut sim);
        let state = sim.store("server").unwrap().membership().state();
        if !was_in {
            assert_eq!(state.role(&id), Some(Role::Member), "back as a member");
        }
        returned = usize::from(!was_in);
    }

    // Everyone inside says something; everyone inside, and nobody else,
    // reads it.
    let log = sim.channel("general").unwrap();
    let before: BTreeSet<EntryId> = entries(&sim).into_iter().collect();
    let people: Vec<String> = sim.names().into_iter().filter(|n| n != "server").collect();
    let mut said = Vec::new();
    for who in &people {
        let text = format!("final word from {who}");
        match sim.post(who, "general", &text) {
            Ok(_) | Err(SimError::Queued(_)) => said.push(text),
            Err(_) => {}
        }
    }
    settle(&mut sim);
    let store = sim.store("server").unwrap();
    let state = store.membership().state();
    assert!(said.len() >= 2, "the owner and one more at least");
    let mut out = 0;
    for who in &people {
        let id = sim.identity(who).unwrap();
        // The bot stops with its person, m0 (even though it isn't removed).
        let inside = if who == "bot" {
            agent_access(store.membership(), &state, &id, &log).is_some_and(|a| a.read)
        } else {
            state.may_access(&id, &log)
        };
        if who == "bot" && !state.is_member(&sim.identity("m0").unwrap()) {
            assert!(!inside, "the bot goes on without m0");
        }
        if inside {
            let texts = sim.texts(who, &log).unwrap();
            for t in &said {
                assert!(texts.contains(t), "{who} can't read \"{t}\"");
            }
            continue;
        }
        out += 1;
        // With everything on their disk, and every entry there is.
        let thief = sim.load_engine(&sim.saved_engine(who).unwrap()).unwrap();
        for e in sim.log_entries("server", &log).unwrap() {
            let new = !before.contains(&e.id());
            if e.entry().kind == Kind::MESSAGE && (new || who == "stranger") {
                assert!(thief.open(store, &e).is_none(), "{who} opened a message");
            }
        }
    }
    // The stranger is always out: no one who could let them in did.
    for n in sim.honest_nodes() {
        let state = sim.store(&n).unwrap().membership().state();
        assert!(!state.is_member(&sim.identity("stranger").unwrap()), "{n}");
        assert!(state.role(&sim.identity("owner").unwrap()) == Some(Role::Owner));
    }
    let held = state.pending.len();
    Seen {
        was_out,
        out,
        back: returned,
        held,
        declared,
    }
}

fn entries(sim: &Sim) -> Vec<EntryId> {
    let log = sim.channel("general").unwrap();
    let list = sim.log_entries("server", &log).unwrap();
    list.iter().map(|e| e.id()).collect()
}

/// Seeds that once failed: the owner, cut off, acted on someone who was out
/// already, while others let them back in. The ban didn't count then.
#[test]
fn acting_on_someone_already_out_while_others_let_them_in() {
    for seed in [0x4904_0701_949c_379f, 0xb042_e269_7148_10ae] {
        let _g = SeedGuard::new(
            "moderation::random_moderation_converges_and_lets_nobody_in",
            seed,
        );
        assert!(
            run(seed, false).was_out,
            "seed {seed:#x} no longer tests this"
        );
    }
}

/// MLS runs are heavy: one case per ten of `PROPTEST_CASES` (at least one;
/// default 6 cases), three at a time.
#[test]
fn random_moderation_converges_and_lets_nobody_in() {
    let list: Vec<u64> = if std::env::var("POOCH_SIM_SEED").is_ok() {
        seeds(0, 1)
    } else {
        let mut rng = SimRng::new(0x510);
        let n = cases(60).div_ceil(10).max(1);
        (0..n).map(|_| rng.next_u64()).collect()
    };
    let n = list.len();
    let part = |seeds: &[u64]| {
        let one = |seed: &u64| {
            let _g = SeedGuard::new(
                "moderation::random_moderation_converges_and_lets_nobody_in",
                *seed,
            );
            run(*seed, true)
        };
        seeds.iter().map(one).collect::<Vec<Seen>>()
    };
    let seen: Vec<Seen> = std::thread::scope(|s| {
        let parts: Vec<_> = list
            .chunks(n.div_ceil(3))
            .map(|c| s.spawn(move || part(c)))
            .collect();
        parts.into_iter().flat_map(|p| p.join().unwrap()).collect()
    });
    let sum = |f: fn(&Seen) -> usize| seen.iter().map(f).sum::<usize>();
    let (out, back, held) = (sum(|s| s.out), sum(|s| s.back), sum(|s| s.held));
    let declared = sum(|s| s.declared);
    eprintln!(
        "{n} runs: {out} people out at the end, {back} came back, {held} held for the owner, \
         {declared} times something was declared void"
    );
    assert!(out >= n, "the stranger at least");
    assert!(n < 6 || declared > 0);
}
