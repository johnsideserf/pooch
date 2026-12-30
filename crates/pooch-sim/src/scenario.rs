//! Random scenarios from a seed, and seed reporting.
//!
//! [`random_run`] builds a community of random size from a seed, then plays
//! a random script against it (posts, bans, removals, returns, role
//! changes, renames, agent
//! pauses and mutes, backdated posts, partitions, heals, frame faults,
//! crashes with and without state, restarts), then heals everything and
//! runs until quiet. The caller checks the outcome.
//!
//! Seeds: [`seeds`] gives [`cases`] seeds derived from a base, or just the
//! seed in `POOCH_SIM_SEED` when that is set (decimal or `0x` hex), to
//! replay one failure. [`SeedGuard`] prints the seed if the test panics.

use pooch_transport_mem::{Faults, SimRng};
use pooch_wire::EntryId;
use pooch_wire::body::Role as Rank;

use crate::sim::{Sim, SimBuilder};

/// Environment variable that replays one seed.
pub const SEED_ENV: &str = "POOCH_SIM_SEED";

/// Number of random cases: `PROPTEST_CASES` if set, else `default`.
pub fn cases(default: u32) -> u32 {
    std::env::var("PROPTEST_CASES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

fn parse_seed(s: &str) -> Option<u64> {
    let s = s.trim();
    match s.strip_prefix("0x") {
        Some(hex) => u64::from_str_radix(hex, 16).ok(),
        None => s.parse().ok(),
    }
}

/// The seeds to run: the one in `POOCH_SIM_SEED`, or `cases(default)`
/// seeds derived from `base`.
pub fn seeds(base: u64, default: u32) -> Vec<u64> {
    if let Some(seed) = std::env::var(SEED_ENV).ok().as_deref().and_then(parse_seed) {
        return vec![seed];
    }
    let mut rng = SimRng::new(base);
    (0..cases(default)).map(|_| rng.next_u64()).collect()
}

/// Prints the seed and how to replay it if dropped during a panic.
#[derive(Debug)]
pub struct SeedGuard {
    seed: u64,
    test: &'static str,
}

impl SeedGuard {
    /// Guards one seeded run of `test` (`"<test file>::<test fn>"`).
    pub fn new(test: &'static str, seed: u64) -> SeedGuard {
        SeedGuard { seed, test }
    }
}

impl Drop for SeedGuard {
    fn drop(&mut self) {
        if std::thread::panicking() {
            let (file, func) = self.test.split_once("::").unwrap_or(("", self.test));
            let target = if file.is_empty() {
                String::new()
            } else {
                format!(" --test {file}")
            };
            eprintln!(
                "\n*** {} failed with seed {:#x}. Replay:\n    {SEED_ENV}={:#x} cargo test -p pooch-sim{target} {func}\n",
                self.test, self.seed, self.seed
            );
        }
    }
}

/// What a random run did, for the test to check.
pub struct RandomRun {
    /// The simulation, healed and quiet (or not, see `quiet`).
    pub sim: Sim,
    /// Ticks the final settling took, or why it did not settle.
    pub quiet: Result<u64, String>,
    /// Members (not the owner) created.
    pub members: Vec<String>,
}

/// Builds a random community from `seed` and plays `steps` random steps.
pub fn random_run(seed: u64, steps: u32) -> RandomRun {
    let mut rng = SimRng::new(seed);
    let n_members = 2 + rng.index(3);
    let mut b = SimBuilder::new(seed).channel("general").channel("dev");
    let mut members = Vec::new();
    for i in 0..n_members {
        let name = format!("m{i}");
        let rank = match rng.below(4) {
            0 => Rank::Admin,
            1 => Rank::Mod,
            _ => Rank::Member,
        };
        b = b.member(&name, rank);
        members.push(name);
    }
    let has_bot = rng.chance(500);
    if has_bot {
        b = b.agent("bot", "owner");
    }
    if rng.chance(300)
        && let Some(m) = members.first()
    {
        b = b.not_direct(m);
    }
    if rng.chance(500) {
        b = b.preload();
    }
    let mut sim = b.build();
    let people: Vec<String> = sim.names().into_iter().filter(|n| n != "server").collect();
    let channels = ["general", "dev"];
    let mut membership_ops = 0;
    let mut remembered: Vec<(&str, Vec<EntryId>, Vec<EntryId>)> = Vec::new();
    for _ in 0..steps {
        let who = people[rng.index(people.len())].clone();
        match rng.below(100) {
            0..=39 => {
                let ch = channels[rng.index(channels.len())];
                let _ = sim.post(&who, ch, &format!("{who} at {}", sim.now()));
            }
            40..=49 if membership_ops < 10 => {
                membership_ops += 1;
                let target = members[rng.index(members.len())].clone();
                let _ = match rng.below(7) {
                    // Spike 10: removed, and back in.
                    5 => sim.remove(&who, &target),
                    6 => sim.add_member(&who, &target),
                    0 => sim.ban(&who, &target),
                    1 => sim.unban(&who, &target),
                    2 => sim.set_role(&who, &target, Rank::Admin),
                    3 => sim.set_role(&who, &target, Rank::Member),
                    _ => sim.rename(&who, "general", &format!("g{}", sim.now())),
                };
            }
            50..=56 => {
                let names = sim.names();
                let groups = 1 + rng.index(3);
                let mut split: Vec<Vec<&str>> = vec![Vec::new(); groups];
                for n in &names {
                    split[rng.index(groups)].push(n);
                }
                let refs: Vec<&[&str]> = split.iter().map(|g| g.as_slice()).collect();
                let _ = sim.partition(&refs);
            }
            57..=62 => sim.heal(),
            63..=66 => {
                let faults = Faults {
                    drop_per_mille: rng.below(150) as u32,
                    dup_per_mille: rng.below(100) as u32,
                    min_delay: 1,
                    max_delay: 1 + rng.below(4),
                };
                sim.set_faults(faults);
            }
            67..=70 => {
                let keep = rng.chance(500);
                if sim.node(&who).is_ok_and(|n| n.is_up()) {
                    let _ = sim.crash(&who, keep);
                }
            }
            71..=76 => {
                if sim.node(&who).is_ok_and(|n| !n.is_up()) {
                    let _ = sim.restart(&who);
                }
            }
            // Spike 8: the owner pauses, resumes, mutes or unmutes the bot.
            77..=80 if has_bot => {
                let on = rng.chance(600);
                let _ = if rng.chance(500) {
                    sim.pause_agent("owner", "bot", on)
                } else {
                    sim.mute_agent("owner", "bot", on)
                };
            }
            // Spike 8: someone remembers the heads now, or signs a post
            // citing heads remembered earlier (a backdated post, or one
            // written offline), stored on their own node.
            81..=85 => {
                let ch = channels[rng.index(channels.len())];
                if rng.chance(400) || remembered.is_empty() {
                    if let (Ok(s), Ok(log)) = (sim.store("server"), sim.channel(ch)) {
                        remembered.push((ch, s.heads(&s.community()), s.heads(&log)));
                    }
                } else if sim.node(&who).is_ok_and(|n| n.is_up()) {
                    let (ch, auth, parents) = remembered[rng.index(remembered.len())].clone();
                    let text = format!("{who} backdated at {}", sim.now());
                    if let Ok(e) = sim.post_citing(&who, ch, &text, &auth, &parents) {
                        let _ = sim.inject(&who, &e);
                    }
                }
            }
            _ => {
                let ticks = 1 + rng.below(12);
                sim.run(ticks);
            }
        }
        sim.step();
    }
    // Heal everything and let it settle.
    sim.heal();
    sim.set_faults(Faults::NONE);
    for n in sim.names() {
        if sim.node(&n).is_ok_and(|x| !x.is_up()) {
            let _ = sim.restart(&n);
        }
    }
    let quiet = sim.run_until_quiet(3000);
    RandomRun {
        sim,
        quiet,
        members,
    }
}
