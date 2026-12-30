//! An app that runs alone: for weeks it has no connection, and the others
//! go on without it. The owner's and an admin's app renew the keys of their
//! channels by themselves meanwhile, and so does the server, so on their
//! return they have to go back to before their own Commits. That mustn't
//! depend on how long they were away, or on how long ago they joined.

#![allow(clippy::unwrap_used)]

use pooch_group::{FORK_WINDOW_MS, GroupKind};
use pooch_sim::{SeedGuard, Sim, SimBuilder, SimError, T0};
use pooch_sync::Limits;
use pooch_transport_mem::SimRng;
use pooch_wire::body::{Body, ChannelCreate, Role};
use pooch_wire::codec::Dec;

const DAY: u64 = 24 * 3_600_000;
const ALL: [&str; 5] = ["server", "owner", "alice", "bob", "carl"];

/// Everybody has been in the community for 200 days. (The first key
/// packages and their private keys are gone by then.) How far the clock was
/// moved comes with it.
fn old_community(seed: u64) -> (Sim, u64) {
    old_community_with(seed, Limits::default())
}

fn old_community_with(seed: u64, limits: Limits) -> (Sim, u64) {
    let mut sim = SimBuilder::new(seed)
        .mls()
        .limits(limits)
        .member("alice", Role::Member)
        .member("bob", Role::Admin)
        .member("carl", Role::Member)
        .build();
    settle(&mut sim);
    for _ in 0..20 {
        sim.skip_clock(10 * DAY);
        settle(&mut sim);
    }
    (sim, 200 * DAY)
}

fn settle(sim: &mut Sim) {
    sim.run_until_quiet(4000).unwrap();
    sim.check_converged().unwrap();
    sim.check_groups().unwrap();
}

fn days(sim: &mut Sim, n: u64) {
    for _ in 0..n {
        sim.skip_clock(DAY);
        sim.run(40);
    }
}

fn post(sim: &mut Sim, who: &str, text: &str) {
    match sim.post(who, "general", text) {
        Ok(_) | Err(SimError::Queued(_)) => {}
        Err(e) => panic!("{who}: {e}"),
    }
}

fn general(sim: &Sim) -> GroupKind {
    GroupKind::Channel(sim.channel("general").unwrap())
}

fn chain_len(sim: &Sim, who: &str) -> usize {
    sim.engine(who).unwrap().chain(general(sim)).len()
}

/// Each of `texts` is there exactly once for everybody.
fn each_read_once(sim: &Sim, texts: &[String]) {
    let log = sim.channel("general").unwrap();
    for who in ALL {
        let there = sim.texts(who, &log).unwrap();
        for text in texts {
            let n = there.iter().filter(|t| *t == text).count();
            assert_eq!(n, 1, "{who}: {text}");
        }
    }
}

/// And nothing is left that somebody can't open.
fn all_read_once(sim: &Sim, texts: &[String]) {
    each_read_once(sim, texts);
    let log = sim.channel("general").unwrap();
    for who in ALL {
        let hidden = sim.view(who, &log).unwrap().unwrap().hidden;
        assert_eq!(hidden, 0, "{who}");
    }
}

/// Everybody writes and everybody reads it.
fn all_talk(sim: &mut Sim) {
    let texts: Vec<String> = ALL.iter().map(|who| format!("{who} is here")).collect();
    for (who, text) in ALL.iter().zip(&texts) {
        post(sim, who, text);
    }
    settle(sim);
    all_read_once(sim, &texts);
}

fn everybody_but(who: &[&str]) -> Vec<&'static str> {
    ALL.into_iter().filter(|n| !who.contains(n)).collect()
}

fn alone_and_back(seed: u64, who: &str, away: u64) {
    let (mut sim, _) = old_community(seed);
    sim.partition(&[&everybody_but(&[who]), &[who]]).unwrap();
    days(&mut sim, away);
    // It did go its own way.
    let g = general(&sim);
    let chain = |who: &str| sim.engine(who).unwrap().chain(g);
    assert_ne!(chain(who), chain("server"));
    sim.heal();
    settle(&mut sim);
    all_talk(&mut sim);
}

#[test]
fn an_admin_comes_back_after_three_weeks_alone() {
    alone_and_back(9200, "bob", 21);
}

#[test]
fn an_admin_comes_back_after_two_months_alone() {
    alone_and_back(9201, "bob", 60);
}

#[test]
fn an_owner_comes_back_after_three_weeks_alone() {
    alone_and_back(9202, "owner", 21);
}

#[test]
fn an_owner_comes_back_after_two_months_alone() {
    alone_and_back(9203, "owner", 60);
}

/// The app is closed and opened again while it is alone, before and after
/// the copy is older than the 72 hours.
#[test]
fn a_restart_while_alone_changes_nothing() {
    for (seed, who) in [(9204, "bob"), (9205, "owner")] {
        let (mut sim, _) = old_community(seed);
        sim.partition(&[&everybody_but(&[who]), &[who]]).unwrap();
        for n in [8, 6, 7] {
            days(&mut sim, n);
            sim.crash(who, true).unwrap();
            days(&mut sim, 1);
            sim.restart(who).unwrap();
        }
        days(&mut sim, 1);
        sim.heal();
        settle(&mut sim);
        all_talk(&mut sim);
    }
}

/// The owner's and an admin's app, each alone, come back together.
#[test]
fn two_apps_alone_come_back_together() {
    for (seed, away) in [(9206, 21), (9207, 60)] {
        let (mut sim, _) = old_community(seed);
        sim.partition(&[&["server", "alice", "carl"], &["owner"], &["bob"]])
            .unwrap();
        days(&mut sim, away);
        sim.heal();
        settle(&mut sim);
        all_talk(&mut sim);
    }
}

/// The same, one after the other.
#[test]
fn two_apps_alone_come_back_one_after_the_other() {
    for (seed, first, last) in [(9208, "bob", "owner"), (9209, "owner", "bob")] {
        let (mut sim, _) = old_community(seed);
        sim.partition(&[&["server", "alice", "carl"], &["owner"], &["bob"]])
            .unwrap();
        days(&mut sim, 21);
        sim.partition(&[&["server", "alice", "carl", first], &[last]])
            .unwrap();
        days(&mut sim, 10);
        sim.heal();
        settle(&mut sim);
        all_talk(&mut sim);
    }
}

/// What was written while alone is read by everybody afterwards, once: by
/// one app alone, and by two that had only each other (a member's among
/// them, who only follows).
#[test]
fn what_was_written_alone_is_read_once() {
    let cases: [(u64, &[&str]); 4] = [
        (9210, &["bob"]),
        (9211, &["owner"]),
        (9212, &["owner", "bob"]),
        (9213, &["bob", "carl"]),
    ];
    for (seed, away) in cases {
        let (mut sim, _) = old_community(seed);
        sim.partition(&[&everybody_but(away), away]).unwrap();
        let mut texts = Vec::new();
        for day in 1..=21 {
            days(&mut sim, 1);
            if day % 3 == 0 {
                for who in away.iter().chain(&["alice"]) {
                    texts.push(format!("{who} on day {day}"));
                    post(&mut sim, who, &texts[texts.len() - 1]);
                }
            }
        }
        sim.run(40);
        sim.heal();
        settle(&mut sim);
        all_read_once(&sim, &texts);
        // And it stays that way when the losing branch's secrets are gone.
        sim.skip_clock(FORK_WINDOW_MS + 3_600_000);
        settle(&mut sim);
        for who in away {
            assert_eq!(sim.engine(who).unwrap().secret_count().1, 0, "{who}");
        }
        all_read_once(&sim, &texts);
        all_talk(&mut sim);
    }
}

/// The connection goes in the moment in which Bob has the server's last
/// Commit, but not yet its statement about it.
#[test]
fn a_connection_lost_before_the_servers_statement() {
    // The server states what it has only now and then.
    let limits = Limits {
        statement_every: 30,
        ..Limits::default()
    };
    let (mut sim, _) = old_community_with(9214, limits);
    post(&mut sim, "alice", "it has just done so");
    sim.run(5);
    sim.skip_clock(8 * DAY);
    let before = chain_len(&sim, "bob");
    while chain_len(&sim, "bob") == before {
        sim.step();
    }
    sim.partition(&[&everybody_but(&["bob"]), &["bob"]])
        .unwrap();
    let last = *sim
        .engine("bob")
        .unwrap()
        .chain(general(&sim))
        .last()
        .unwrap();
    let server = sim.identity("server").unwrap();
    let store = sim.store("bob").unwrap();
    let stated = store
        .statements()
        .filter(|s| s.signer == server)
        .flat_map(|s| s.heads_of(&store.key_log()))
        .any(|h| store.is_ancestor(&last, h));
    assert!(!stated, "the statement was quicker: no test");
    days(&mut sim, 21);
    sim.heal();
    settle(&mut sim);
    all_talk(&mut sim);
}

/// The way back is slow: the server's statement about Bob's Commits is here
/// before the server's own Commits are. The copy has to wait for those.
#[test]
fn a_statement_that_comes_before_what_it_states() {
    let limits = Limits {
        want_batch: 4,
        max_entries_per_request: 4,
        max_inflight_per_peer: 1,
        statement_every: 1,
        statement_quiet_max: 1,
        ..Limits::default()
    };
    let (mut sim, _) = old_community_with(9216, limits);
    sim.partition(&[&everybody_but(&["bob"]), &["bob"]])
        .unwrap();
    for i in 0..6 {
        let body = Body::ChannelCreate(ChannelCreate {
            name: format!("c{i}"),
            topic: String::new(),
        });
        sim.act("server", body).unwrap();
    }
    days(&mut sim, 21);
    let g = general(&sim);
    let chain = |sim: &Sim, who: &str| sim.engine(who).unwrap().chain(g);
    let servers = chain(&sim, "server");
    let first = chain(&sim, "bob")
        .into_iter()
        .find(|c| !servers.contains(c))
        .unwrap();
    let server = sim.identity("server").unwrap();
    sim.heal();
    let mut early = false;
    for _ in 0..1000 {
        sim.step();
        let store = sim.store("bob").unwrap();
        early |= chain(&sim, "bob").contains(&first)
            && store
                .statements()
                .filter(|s| s.signer == server)
                .flat_map(|s| s.heads_of(&store.key_log()))
                .any(|h| store.is_ancestor(&first, h));
    }
    assert!(early, "the server's Commits were quicker: no test");
    settle(&mut sim);
    all_talk(&mut sim);
}

/// Bob's app goes on alone, the owner's follows it, and then each goes on
/// alone. When they meet, Bob would have to go back to a point after
/// Commits of his own that openmls can't apply again. He keeps his copy,
/// and with the server, who has Commits for earlier slots, all is well.
#[test]
fn two_apps_that_met_before_the_server_came() {
    for (seed, first, apart) in [(9217, 15, 9), (9218, 22, 16)] {
        let (mut sim, _) = old_community(seed);
        let others: &[&str] = &["server", "alice", "carl"];
        let mut texts = Vec::new();
        let mut write = |sim: &mut Sim, who: &str| {
            texts.push(format!("{who}, no. {}", texts.len()));
            post(sim, who, &texts[texts.len() - 1]);
            sim.run(40);
        };
        sim.partition(&[others, &["owner"], &["bob"]]).unwrap();
        sim.crash("owner", true).unwrap();
        days(&mut sim, first);
        write(&mut sim, "bob");
        sim.partition(&[others, &["owner", "bob"]]).unwrap();
        sim.restart("owner").unwrap();
        sim.run(200);
        write(&mut sim, "owner");
        assert_eq!(chain_len(&sim, "owner"), chain_len(&sim, "bob"));
        sim.partition(&[others, &["owner"], &["bob"]]).unwrap();
        days(&mut sim, apart);
        write(&mut sim, "owner");
        write(&mut sim, "bob");
        sim.partition(&[others, &["owner", "bob"]]).unwrap();
        days(&mut sim, 5);
        write(&mut sim, "alice");
        sim.heal();
        settle(&mut sim);
        each_read_once(&sim, &texts);
        all_talk(&mut sim);
    }
}

/// The ages (ms) of the copies for rolling back that `who` has on disk for
/// its groups, and what is in them.
fn copies(sim: &Sim, who: &str, now: u64) -> Vec<(u64, Vec<u8>)> {
    let records = sim.engine(who).unwrap().records();
    let copies = records
        .into_iter()
        .filter(|(k, _)| k.starts_with(b"g/") && k[34..].starts_with(b"/n/"));
    copies
        .map(|(_, v)| {
            let mut d = Dec::new(&v);
            d.array_of(3).unwrap();
            d.list(|d| {
                d.array_of(2)?;
                d.bytes()?;
                d.bytes().map(drop)
            })
            .unwrap();
            (now - d.u64().unwrap(), v)
        })
        .collect()
}

/// While it is alone, an app keeps one copy that is older than the 72
/// hours, never more, and it holds no private key of a key package. Once a
/// server has stated what the app has, the 72 hours apply again. Whoever
/// has a connection keeps none at all.
#[test]
fn only_one_old_copy_is_kept_and_only_while_alone() {
    let (mut sim, mut skipped) = old_community(9215);
    sim.partition(&[&everybody_but(&["bob"]), &["bob"]])
        .unwrap();
    let mut kept_for = 0;
    for day in 1..=60 {
        days(&mut sim, 1);
        skipped += DAY;
        let now = T0 + sim.now() * 1000 + skipped;
        let old = |who: &str| {
            let mut all = copies(&sim, who, now);
            all.retain(|(age, _)| *age >= FORK_WINDOW_MS);
            all
        };
        for who in ["server", "owner", "alice"] {
            assert!(old(who).is_empty(), "day {day}: {who}");
        }
        let bobs = old("bob");
        assert!(bobs.len() <= 1, "day {day}: {}", bobs.len());
        if let Some((age, copy)) = bobs.first() {
            // Always the first one, not the latest.
            assert!(*age > kept_for, "day {day}");
            kept_for = *age;
            for private in privates(&sim, "bob") {
                assert!(!has_key(copy, &private), "day {day}");
            }
        }
    }
    assert!(kept_for > 45 * DAY, "{} days", kept_for / DAY);
    sim.heal();
    settle(&mut sim);
    days(&mut sim, 4);
    skipped += 4 * DAY;
    let now = T0 + sim.now() * 1000 + skipped;
    for (age, _) in copies(&sim, "bob", now) {
        assert!(age < FORK_WINDOW_MS);
    }
    all_talk(&mut sim);
}

/// Random absences of up to two weeks each, by any number of people, alone
/// or with each other, with restarts in between. With the server up,
/// everybody is in every group again afterwards and has read, once, what
/// was written.
///
/// One case per ten of `PROPTEST_CASES`, like the other runs with real MLS.
#[test]
fn random_absences_leave_nobody_outside() {
    let n = pooch_sim::cases(40).div_ceil(10).max(1);
    let list = if std::env::var(pooch_sim::scenario::SEED_ENV).is_ok() {
        pooch_sim::seeds(0, 1)
    } else {
        // The first two once found something: a group dropped although the
        // server's Commit was still to come, and a message never sealed
        // again.
        let known = [0xaed1_4504_d498_8f99, 0x5eab_1ae8_c4b1_017a];
        let mut rng = SimRng::new(0xA10E);
        known
            .into_iter()
            .chain((0..n).map(|_| rng.next_u64()))
            .collect()
    };
    for seed in list {
        let _g = SeedGuard::new("alone::random_absences_leave_nobody_outside", seed);
        random_absences(seed);
    }
}

fn random_absences(seed: u64) {
    let (mut sim, _) = old_community(seed);
    let mut rng = SimRng::new(seed);
    let mut texts = Vec::new();
    for round in 0..5 {
        let mut split: Vec<Vec<&str>> = vec![vec!["server"], Vec::new(), Vec::new(), Vec::new()];
        for who in &ALL[1..] {
            split[rng.index(4)].push(who);
        }
        let refs: Vec<&[&str]> = split.iter().map(Vec::as_slice).collect();
        sim.partition(&refs).unwrap();
        for _ in 0..1 + rng.below(14) {
            let who = ALL[1 + rng.index(4)];
            match rng.below(10) {
                0 => {
                    sim.crash(who, true).unwrap();
                    days(&mut sim, 1);
                    sim.restart(who).unwrap();
                }
                1..=4 => {
                    texts.push(format!("{who}, round {round}, no. {}", texts.len()));
                    post(&mut sim, who, &texts[texts.len() - 1]);
                    days(&mut sim, 1);
                }
                _ => days(&mut sim, 1),
            }
        }
    }
    sim.heal();
    settle(&mut sim);
    // (Not `all_read_once`: what was sealed again on a branch that then lost
    // as well stays in the log, and only its author can tell what it is.)
    each_read_once(&sim, &texts);
    let texts: Vec<String> = ALL.iter().map(|who| format!("{who} is here")).collect();
    for (who, text) in ALL.iter().zip(&texts) {
        post(&mut sim, who, text);
    }
    settle(&mut sim);
    each_read_once(&sim, &texts);
}

/// The private keys of `who`'s key packages.
fn privates(sim: &Sim, who: &str) -> Vec<Vec<u8>> {
    let records = sim.engine(who).unwrap().records();
    let mut d = Dec::new(&records[&b"p"[..]]);
    d.list(|d| {
        d.array_of(4)?;
        d.bytes()?;
        let private = d.bytes()?.to_vec();
        d.bytes()?;
        d.u64()?;
        Ok(private)
    })
    .unwrap()
}

/// Whether `data` has the key `private`, as it is or the way openmls's
/// values are stored (JSON: a list of numbers).
fn has_key(data: &[u8], private: &[u8]) -> bool {
    let list: Vec<String> = private.iter().map(u8::to_string).collect();
    let list = list.join(",").into_bytes();
    let has = |x: &[u8]| data.windows(x.len()).any(|w| w == x);
    has(private) || has(&list)
}
