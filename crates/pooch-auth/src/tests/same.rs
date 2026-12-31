//! Every answer about random histories is the one that the code gave before
//! its cost was brought down ([`super::before`]): whether each entry counts
//! and why not, what is known of it, whose the devices are, the state at any
//! frontier, and what a server says at its door.
//!
//! Here a list of three entries is a long one already, and what was before
//! an entry is kept in small pieces, so that both ways of asking are used.

use super::before::{Before, Tally};
use super::props::shuffled;
use super::*;

/// Numbers that look random and are the same in every run (xorshift).
pub(super) struct Dice(u64);

impl Dice {
    pub fn new(seed: u64) -> Dice {
        let mut d = Dice(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
        (0..5).for_each(|_| {
            d.roll(2);
        });
        d
    }

    pub fn roll(&mut self, sides: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 16) as usize % sides.max(1)
    }

    fn of<'a, T>(&mut self, all: &'a [T]) -> &'a T {
        &all[self.roll(all.len())]
    }
}

/// What a history is mostly about.
#[derive(Clone, Copy)]
struct Taste {
    /// Of ten entries: how many are about roles and who is in.
    power: usize,
    /// And about devices and recoveries.
    devices: usize,
    /// How many people take part.
    people: usize,
    /// How far back somebody may cite.
    back: usize,
}

const TASTES: [Taste; 5] = [
    Taste {
        power: 5,
        devices: 2,
        people: 7,
        back: 40,
    },
    // Quarrels: few people, all at once.
    Taste {
        power: 9,
        devices: 0,
        people: 4,
        back: 60,
    },
    Taste {
        power: 9,
        devices: 0,
        people: 6,
        back: 8,
    },
    // Chains of devices.
    Taste {
        power: 2,
        devices: 7,
        people: 3,
        back: 30,
    },
    // In a line, mostly.
    Taste {
        power: 4,
        devices: 3,
        people: 7,
        back: 2,
    },
];

fn name_of(i: usize) -> Body {
    Body::ProfileSet(ProfileSet {
        name: format!("p{i}"),
        avatar: None,
    })
}

/// A random history. Anybody signs anything, with any key, on top of
/// anything: most of it is what no honest app would.
pub(super) fn history(seed: u64) -> Log {
    write_history(seed, false)
}

/// The same with bans, removals and demotions declared void, and other
/// things that can't be.
pub(super) fn history_with_voids(seed: u64) -> Log {
    write_history(seed, true)
}

fn write_history(seed: u64, voids: bool) -> Log {
    let mut d = Dice::new(seed);
    let taste = TASTES[d.roll(TASTES.len())];
    let (mut log, owner, alice, bob, carol, head) = community();
    let dave = log.identity(40, &[head]);
    let on = log.add(&owner, &dave, &[dave.id]);
    let bot = log.identity_with(50, Some(dave.id), &[on]);
    let on = log.add(&owner, &bot, &[bot.id]);
    let on = log.role(&owner, &carol, Role::Mod, &[on]);
    let eve = log.identity(41, &[on]);
    let mut on = eve.id;
    if d.roll(2) == 0 {
        on = log.add(&owner, &eve, &[on]);
        on = log.role(&owner, &eve, Role::Admin, &[on]);
    }
    for who in [&carol, &dave] {
        if d.roll(2) == 0 {
            on = log.role(&owner, who, Role::Admin, &[on]);
        }
    }
    let mut channels = vec![log.channel(&owner, "general", &[on])];
    let start = log.entries.len() - 1;
    let people = [alice, bob, carol, dave, eve, bot, owner];
    let seeds = [10u8, 20, 30, 40, 41, 50, 1];
    // The key of everybody's next recovery code, and those used.
    let mut codes: Vec<Vec<u8>> = vec![Vec::new(); people.len()];
    let mut line: Vec<EntryId> = vec![channels[0]; people.len()];
    for i in 0..5 + d.roll(60) {
        // (The owner is the last one, and does a little always.)
        let a = match d.roll(8) {
            0 => people.len() - 1,
            _ => d.roll(taste.people),
        };
        let (who, target) = (&people[a], &people[d.roll(taste.people)]);
        let len = log.entries.len();
        if voids && d.roll(6) == 0 {
            // Mostly the owner, about something that can be void, and mostly
            // having seen it.
            let by = match d.roll(8) {
                0 => a,
                _ => people.len() - 1,
            };
            let out = |e: &&SignedEntry| {
                let kind = e.entry().kind;
                kind == Kind::BAN || kind == Kind::MEMBER_REMOVE || kind == Kind::ROLE_SET
            };
            let outs: Vec<EntryId> = log
                .entries
                .iter()
                .filter(out)
                .map(SignedEntry::id)
                .collect();
            let mut entries: Vec<EntryId> = (0..1 + d.roll(3))
                .map(|_| match d.roll(12) {
                    0 => d.of(&log.entries).id(),
                    _ => outs[outs.len() - 1 - d.roll(outs.len().min(8))],
                })
                .collect();
            entries.sort();
            entries.dedup();
            let on = match d.roll(4) {
                0 => vec![line[by]],
                1 => vec![log.entries[len - 1 - d.roll(6)].id()],
                _ => log.view().heads(),
            };
            let signer = match d.roll(10) {
                0 => key(100 + d.roll(14) as u8),
                _ => key(seeds[by]),
            };
            let body = Body::Void(Void { entries });
            line[by] = log.write_ts(&signer, people[by].id, body, &on, 0);
            if d.roll(2) == 0 {
                let to = line[by];
                line.fill(to);
            }
            continue;
        }
        if taste.power > 4 && d.roll(12) == 0 && who.id != target.id {
            // Two ban each other at once, and everybody hears of both.
            let on = [log.entries[len - 1].id()];
            let ban = |target: &Who| {
                Body::Ban(Ban {
                    target: target.id,
                    reason: None,
                })
            };
            let b = people.iter().position(|p| p.id == target.id).unwrap_or(0);
            let one = log.write_ts(&key(seeds[a]), who.id, ban(target), &on, 0);
            let two = log.write_ts(&key(seeds[b]), target.id, ban(who), &on, 0);
            let head = &people[people.len() - 1];
            let both = log.write_ts(&head.key, head.id, name_of(i), &[one, two], 0);
            line.fill(both);
            continue;
        }
        let mut on = match d.roll(10) {
            0..=3 => vec![line[a]],
            4 | 5 => vec![line[a], line[d.roll(people.len())]],
            6 | 7 => vec![log.entries[len - 1].id()],
            _ => (0..1 + d.roll(3))
                .map(|_| log.entries[(len - 1 - d.roll(taste.back.min(len))).max(start)].id())
                .collect(),
        };
        on.sort();
        on.dedup();
        // Mostly one of their own devices.
        let own = [seeds[a], 100 + 2 * a as u8, 101 + 2 * a as u8];
        let key_of = |d: &mut Dice| match d.roll(12) {
            0 => key(100 + d.roll(14) as u8),
            1..=3 => key(own[1 + d.roll(2)]),
            _ => key(own[0]),
        };
        let signer = key_of(&mut d);
        let kind = d.roll(10);
        let body = if kind < taste.power {
            let role = *d.of(&[
                Role::Member,
                Role::Mod,
                Role::Admin,
                Role::Admin,
                Role::Owner,
            ]);
            match d.roll(12) {
                0..=3 => Body::Ban(Ban {
                    target: target.id,
                    reason: None,
                }),
                4 | 5 => Body::MemberRemove(MemberRemove { target: target.id }),
                6 => Body::Unban(Unban { target: target.id }),
                7 | 8 => Body::MemberAdd(MemberAdd {
                    identity: target.id,
                }),
                _ => Body::RoleSet(RoleSet {
                    target: target.id,
                    role,
                }),
            }
        } else if kind < taste.power + taste.devices {
            let device = key_of(&mut d).public();
            match d.roll(9) {
                0..=3 => Body::DeviceAdd(DeviceChange { device }),
                4..=6 => Body::DeviceRemove(DeviceChange { device }),
                7 if d.roll(3) == 0 => {
                    // Somebody else claims the key as their first.
                    log.write_ts(
                        &signer,
                        Hash::ZERO,
                        Body::IdentityGenesis(IdentityGenesis::Person {
                            recovery: key(180 + d.roll(20) as u8).public(),
                        }),
                        &on,
                        0,
                    );
                    continue;
                }
                _ => {
                    let first = if a == people.len() - 1 {
                        key(FOUNDER_CODE)
                    } else {
                        code_of(seeds[a])
                    };
                    let used = codes[a].len();
                    let code = match d.roll(4) {
                        0 if used > 1 => key(codes[a][d.roll(used)]),
                        _ => codes[a].last().map_or(first, |n| key(*n)),
                    };
                    let next = 120 + (8 * a + used % 8) as u8;
                    codes[a].push(next);
                    let mut devices = vec![key_of(&mut d).public()];
                    if d.roll(3) == 0 {
                        devices.push(key_of(&mut d).public());
                    }
                    devices.sort();
                    devices.dedup();
                    let body = Body::IdentityRecover(IdentityRecover {
                        next: key(next).public(),
                        devices: (d.roll(5) > 0).then_some(devices),
                    });
                    line[a] = log.write_ts(&code, who.id, body, &on, 0);
                    continue;
                }
            }
        } else {
            let channel = *d.of(&channels);
            let agent = if d.roll(4) == 0 {
                target.id
            } else {
                people[5].id
            };
            let some: Vec<IdentityId> = people.iter().map(|p| p.id).collect();
            let some = some[..1 + d.roll(3)].to_vec();
            let caps = AgentCaps {
                can_dm: d.roll(2) == 0,
                rate_limit_per_min: d.roll(3) as u32,
                ..default_agent_cap()
            };
            match d.roll(12) {
                0 => Body::ChannelCreate(ChannelCreate {
                    name: format!("c{i}"),
                    topic: "about".into(),
                }),
                1 | 2 => Body::ChannelSet(ChannelSet {
                    channel,
                    name: (d.roll(2) == 0).then(|| format!("n{i}")),
                    topic: (d.roll(2) == 0).then(|| format!("t{i}")),
                }),
                3 => Body::ChannelMembers(ChannelMembers {
                    channel,
                    members: (d.roll(3) > 0).then_some(some),
                }),
                4 => Body::DmOpen(DmOpen {
                    members: vec![who.id, target.id],
                }),
                5 => Body::ServerList(ServerList { servers: some }),
                6 | 7 => Body::ProfileSet(ProfileSet {
                    name: (*d.of(&["", "Ann", "Bo", " bad"])).to_owned(),
                    avatar: None,
                }),
                8 => Body::AgentPause(AgentFlag {
                    agent,
                    on: d.roll(2) == 0,
                }),
                9 => Body::AgentMute(AgentFlag {
                    agent,
                    on: d.roll(2) == 0,
                }),
                10 => Body::AgentCap(AgentCap { agent, caps }),
                _ => Body::ProtocolLevel(ProtocolLevel {
                    level: 1 + d.roll(4) as u32,
                }),
            }
        };
        let creates = matches!(body, Body::ChannelCreate(_));
        line[a] = log.write_ts(&signer, who.id, body, &on, 0);
        if creates {
            channels.push(line[a]);
        }
    }
    log
}

/// Both views say the same about everything.
fn same(new: &MembershipView, old: &Before, entries: &[SignedEntry], d: &mut Dice, about: &str) {
    let g = new.graph();
    for (n, e) in entries.iter().enumerate() {
        let id = e.id();
        let kind = e.entry().kind;
        assert_eq!(g.idx(&id), Some(n));
        let (is, was) = (new.verdict_at(n), old.verdict_at(n));
        assert_eq!(is, was, "{about}: entry {n}, {kind:?}");
        assert_eq!(new.facts(&id), old.facts(n), "{about}: entry {n}, {kind:?}");
        let who = e.author_identity();
        assert_eq!(
            new.identities().stands(g, &who, n),
            old.identities.stands(&old.graph, &who, n),
            "{about}: entry {n} stands"
        );
    }
    let everything: Vec<EntryId> = g.heads();
    for round in 0..5 {
        let heads: Vec<EntryId> = match round {
            0 => everything.clone(),
            _ => (0..1 + d.roll(3)).map(|_| d.of(entries).id()).collect(),
        };
        let (set, was) = (g.closure_of_ids(&heads), old.graph.closure_of_ids(&heads));
        assert!(set.iter().eq(was.iter()));
        assert_eq!(new.state_in(&set), old.state_in(&was), "{about}: state");
        let ids = new.identities();
        for e in entries.iter().rev().take(20) {
            let (who, device) = (e.author_identity(), e.entry().device);
            assert_eq!(
                ids.device_valid_in(g, &who, &device, &set),
                old.identities.device_valid_in(&who, &device, &was),
                "{about}: device"
            );
            assert_eq!(
                ids.recoveries_in(&who, &set),
                old.identities.recoveries_in(&who, &was),
                "{about}: recoveries"
            );
            assert_eq!(
                ids.revocations(g, &who, &device),
                old.identities.revocations(&old.graph, &who, &device),
                "{about}: revocations"
            );
        }
    }
}

/// How many histories: more with `PROPTEST_CASES`.
pub(super) fn cases() -> u64 {
    let given = std::env::var("PROPTEST_CASES").ok();
    given.and_then(|v| v.parse().ok()).unwrap_or(150) * 10
}

pub(super) fn first_case() -> u64 {
    let given = std::env::var("POOCH_FIRST_CASE").ok();
    given.and_then(|v| v.parse().ok()).unwrap_or(1)
}

/// Everything about one history: as a whole, and in another order and in
/// pieces as they come in.
pub(super) fn compare(log: &Log, seed: u64, d: &mut Dice, seen: &mut Tally) {
    let about = format!("history {seed}");
    let old = Before::build(&log.entries);
    (0..log.entries.len()).for_each(|n| seen.note(n, &old));
    same(&log.view(), &old, &log.entries, d, &about);

    let prio: Vec<u32> = (0..32).map(|_| d.roll(1000) as u32).collect();
    let mixed = shuffled(&log.entries, &prio);
    let mut view = MembershipView::build(mixed[..1].to_vec()).expect("builds");
    let mut have = 1;
    while have < mixed.len() {
        let more = (1 + d.roll(3) * d.roll(6)).min(mixed.len() - have);
        view = view
            .with(mixed[have..have + more].to_vec())
            .expect("builds");
        have += more;
        if d.roll(6) == 0 || have == mixed.len() {
            let old = Before::build(&mixed[..have]);
            let about = format!("{about}, {have} of {}", mixed.len());
            same(&view, &old, &mixed[..have], d, &about);
        }
    }
}

/// What a server asks about an entry at its door, whatever it has seen
/// since. `said` counts the answers.
pub(super) fn compare_known(log: &Log, seed: u64, said: &mut [usize; 2]) {
    let d = &mut Dice::new(seed + 9);
    // It has all but a few, and gets those one by one.
    let have = log.entries.len() - 1 - d.roll(12);
    let mut view = MembershipView::build(log.entries[..have].to_vec()).expect("builds");
    let old = Before::build(&log.entries);
    for (n, e) in log.entries.iter().enumerate().skip(have) {
        let was = old.counted_when_signed(&log.entries, e);
        said[usize::from(was)] += 1;
        assert_eq!(
            view.counted_when_signed(e),
            was,
            "history {seed}, entry {n}, {:?}",
            e.entry().kind
        );
        // And all that its author knew, one by one.
        let known = view.as_known_to(e).expect("builds");
        let set = old.graph.closure_of_ids(&[e.id()]);
        let past: Vec<SignedEntry> = set.iter().map(|n| log.entries[n].clone()).collect();
        let then = Before::build(&past);
        for (m, p) in past.iter().enumerate() {
            let about = format!("history {seed}, entry {n} about {:?}", p.entry().kind);
            assert_eq!(known.verdict(&p.id()), Some(then.verdict_at(m)), "{about}");
            assert_eq!(known.facts(&p.id()), then.facts(m), "{about}");
        }
        let all = then.graph.closure_of_ids(&[e.id()]);
        assert_eq!(known.state_at(&[e.id()]), then.state_in(&all));
        view = view.with([e.clone()]).expect("builds");
    }
}

#[test]
fn every_answer_is_the_same_as_before() {
    let mut seen = Tally::default();
    for seed in first_case()..first_case() + cases() {
        compare(&history(seed), seed, &mut Dice::new(seed + 7), &mut seen);
    }
    // They do get to the hard cases.
    for what in [
        "Contested",
        "ConcurrentRemoval",
        "Outranked",
        "AuthorityCycle",
        "ConcurrentRevocation",
        "DeviceRevokedConcurrently",
        "Invalid(Overruled",
        "IdentityInvalid(Overruled",
        "PendingOwnerReview",
        "AgentStopped",
        "RecoveryKeyUsed",
        "DeviceKeyInUse",
    ] {
        assert!(seen.often(what) >= 5, "{what}: {:?}", seen.0);
    }
}

/// What a server asks about an entry at its door, whatever it has seen since.
#[test]
fn what_counted_when_signed_is_the_same_as_before() {
    let mut said = [0, 0];
    for seed in first_case()..first_case() + cases() {
        compare_known(&history(seed), seed, &mut said);
    }
    assert!(said.iter().all(|n| *n > 100), "{said:?}");
}
