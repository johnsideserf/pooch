//! An app that runs alone: for weeks it has no connection, and the others
//! go on without it. The owner's and an admin's app renew the keys of their
//! channels by themselves meanwhile, and so does the server, so on their
//! return they have to go back to before their own Commits. That mustn't
//! depend on how long they were away, or on how long ago they joined.

#![allow(clippy::unwrap_used)]

use pooch_group::chain::KeyLog;
use pooch_group::{FORK_WINDOW_MS, GroupKind};
use pooch_sim::{SeedGuard, Sim, SimBuilder, SimError, T0};
use pooch_sync::Limits;
use pooch_transport_mem::SimRng;
use pooch_wire::body::{Body, ChannelCreate, MlsOrder, Role};
use pooch_wire::codec::Dec;
use pooch_wire::{EntryId, SignedEntry};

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
        sim.pass_time(DAY);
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
        sim.pass_time(FORK_WINDOW_MS + 3_600_000);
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
/// alone. When they meet, Bob has to go back to a point after Commits of
/// his own, which openmls can't apply again: he needs the copy from just
/// there. Then the server comes, with Commits for earlier slots, and wins.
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
        // Those two can go on together without waiting for the server.
        let log = sim.channel("general").unwrap();
        for who in ["owner", "bob"] {
            let there = sim.texts(who, &log).unwrap();
            for text in ["owner, no. 2", "bob, no. 3"] {
                let n = there.iter().filter(|t| *t == text).count();
                assert_eq!(n, 1, "{who}: {text}");
            }
        }
        write(&mut sim, "alice");
        sim.heal();
        settle(&mut sim);
        each_read_once(&sim, &texts);
        these_talk(&mut sim, &ALL, "together");
        only_reposts_are_hidden(&sim);
    }
}

/// What somebody can't open was sealed again on a branch that lost later:
/// its author still can, and it is a copy of an earlier message.
fn only_reposts_are_hidden(sim: &Sim) {
    let log = sim.channel("general").unwrap();
    let opened = |who: &str, e: &SignedEntry| {
        let store = sim.store(who).unwrap();
        sim.engine(who).unwrap().open(store, e)
    };
    for who in ALL {
        let hidden = sim.view(who, &log).unwrap().unwrap().hidden;
        let entries = sim.log_entries(who, &log).unwrap();
        let copies = entries
            .iter()
            .filter(|e| opened(who, e).is_none())
            .filter(|e| {
                ALL.iter()
                    .filter_map(|a| opened(a, e))
                    .any(|o| o.origin.is_some())
            })
            .count();
        assert!(hidden <= copies, "{who}: {hidden} hidden, {copies} copies");
    }
}

/// The ages (ms) of the copies for rolling back that `who` has on disk for
/// its groups, and all there is of each.
fn copies(sim: &Sim, who: &str, now: u64) -> Vec<(u64, Vec<u8>)> {
    let records = sim.engine(who).unwrap().records();
    let copies = records
        .iter()
        .filter(|(k, _)| k.starts_with(b"g/") && k[34..].starts_with(b"/n/"));
    copies
        .map(|(k, v)| {
            let mut d = Dec::new(v);
            d.array_of(2).unwrap();
            let taken_at = d.u64().unwrap();
            let rest = [&k[..34], b"/c/", &k[37..]].concat();
            let rest = records.iter().filter(|(k, _)| k.starts_with(&rest));
            let rest: Vec<u8> = rest.flat_map(|(_, v)| v.to_vec()).collect();
            assert!(rest.len() > 1000);
            (now - taken_at, [&v[..], &rest].concat())
        })
        .collect()
}

/// However long an app is alone, it keeps no more than 26 old copies of a
/// group: always the first, which it needs if the server went on by itself,
/// and the newest.
#[test]
fn an_app_alone_for_forty_weeks_keeps_26_old_copies() {
    let (mut sim, skipped) = old_community(9235);
    let g = general(&sim);
    sim.partition(&[&everybody_but(&["bob"]), &["bob"]])
        .unwrap();
    let (mut first, mut most) = (None, 0);
    for week in 1..=40 {
        // (Day by day it takes seven times as long and shows the same.)
        sim.pass_time(7 * DAY);
        sim.run(40);
        let now = T0 + sim.now() * 1000 + skipped + week * 7 * DAY;
        // (When each was made.)
        let mut old = copies(&sim, "bob", now);
        old.retain(|(age, _)| *age >= FORK_WINDOW_MS);
        let made: Vec<u64> = old.iter().map(|(age, _)| now - age).collect();
        assert!(made.len() <= 26, "week {week}: {}", made.len());
        most = most.max(made.len());
        if let Some(m) = made.iter().min() {
            assert_eq!(*first.get_or_insert(*m), *m, "week {week}");
            // (He makes one a week. The last may not be old yet.)
            let newest = now - made.iter().max().unwrap();
            assert!(newest < 15 * DAY, "week {week}: {} days", newest / DAY);
        }
    }
    assert_eq!(most, 26);
    assert!(sim.engine("bob").unwrap().chain(g).len() > 38);
    sim.heal();
    settle(&mut sim);
    these_talk(&mut sim, &ALL, "after forty weeks");
}

/// While it is alone, an app keeps copies that are older than the 72 hours
/// only from before Commits of its own, and they hold no private key of a
/// key package. Once a server has ordered what the app has, the 72 hours
/// apply again. Whoever has a connection keeps none at all.
#[test]
fn old_copies_are_kept_only_while_alone() {
    let (mut sim, mut skipped) = old_community(9215);
    sim.partition(&[&everybody_but(&["bob"]), &["bob"]])
        .unwrap();
    let mut kept_for = 0;
    let mut most = 0;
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
        // One from before the first Commit he made alone, and one for each
        // later one of his: he makes one a week.
        assert!(
            bobs.len() as u64 <= day / 7 + 1,
            "day {day}: {}",
            bobs.len()
        );
        most = most.max(bobs.len());
        if let Some((age, _)) = bobs.first() {
            // Always from the first one on.
            assert!(*age > kept_for, "day {day}");
            kept_for = *age;
        }
        for (_, copy) in &bobs {
            for private in privates(&sim, "bob") {
                assert!(!has_key(copy, &private), "day {day}");
            }
        }
    }
    assert!(kept_for > 45 * DAY, "{} days", kept_for / DAY);
    assert!(most > 1);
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

/// Bob's and the owner's app, with two members to ban and a DM of the two,
/// `joined` days after they joined.
fn two_who_order(seed: u64, joined: u64) -> Sim {
    let mut sim = SimBuilder::new(seed)
        .mls()
        .member("alice", Role::Member)
        .member("bob", Role::Admin)
        .member("carl", Role::Member)
        .member("dora", Role::Member)
        .member("eve", Role::Member)
        .build();
    settle(&mut sim);
    sim.open_dm("bob", &["owner"]).unwrap();
    settle(&mut sim);
    for _ in 0..joined / 10 {
        sim.skip_clock(10 * DAY);
        settle(&mut sim);
    }
    sim
}

/// The groups that the server's order counts in: how many of its Commits
/// each has, and how many orders by the server for them.
fn servers_orders(sim: &Sim) -> Vec<(GroupKind, usize, usize)> {
    let store = sim.store("server").unwrap();
    let log = KeyLog::read(store);
    let me = sim.identity("server").unwrap();
    let view = store.membership();
    let kinds = pooch_group::roster::desired(view, &view.state()).into_keys();
    let by_me = |c: &EntryId| {
        let mine = log.orders_for(c).iter().filter(|o| o.author == me);
        mine.count()
    };
    kinds
        .map(|kind| {
            let chain = sim.engine("server").unwrap().chain(kind);
            (kind, chain.len(), chain.iter().map(by_me).sum())
        })
        .collect()
}

/// While the server is down, the owner's and Bob's app each ban somebody.
/// Bob's is back first and the server goes on from his Commit; the owner's
/// comes when nobody has a copy from before that any more. It has the higher
/// rank, but what the server has gone on from stands.
#[test]
fn the_owner_comes_back_long_after_an_admin() {
    for (seed, joined, alone) in [(9220, 30, 2), (9221, 200, 2), (9223, 200, 9)] {
        let mut sim = two_who_order(seed, joined);
        sim.crash("server", true).unwrap();
        sim.partition(&[&["server"], &["alice"], &["carl"], &["owner"], &["bob"]])
            .unwrap();
        sim.run(20);
        sim.ban("bob", "dora").unwrap();
        sim.ban("owner", "eve").unwrap();
        // (After more than a week there is a renewal of the DM as well.)
        days(&mut sim, alone);
        post(&mut sim, "bob", "from bob, alone");
        post(&mut sim, "owner", "from the owner, alone");
        sim.restart("server").unwrap();
        sim.partition(&[&["server", "bob", "alice", "carl"], &["owner"]])
            .unwrap();
        days(&mut sim, 5);
        sim.heal();
        settle(&mut sim);
        let texts = ["from bob, alone", "from the owner, alone"].map(String::from);
        each_read_once(&sim, &texts);
        // One order by the server for each Commit, not more, and no new
        // ones for old Commits, whether it starts again or not.
        let before = servers_orders(&sim);
        assert!(before.len() >= 2);
        for (kind, commits, orders) in &before {
            assert_eq!(commits, orders, "{kind:?}");
        }
        sim.crash("server", true).unwrap();
        sim.run(5);
        sim.restart("server").unwrap();
        settle(&mut sim);
        sim.run(100);
        assert_eq!(servers_orders(&sim), before);
        all_talk(&mut sim);
    }
}

/// The server goes down in the moment in which it has Bob's Commits.
#[test]
fn a_server_that_starts_again_still_orders_what_it_follows() {
    let mut sim = two_who_order(9222, 200);
    sim.crash("server", true).unwrap();
    sim.partition(&[&["server", "alice", "carl"], &["owner"], &["bob"]])
        .unwrap();
    sim.run(20);
    sim.ban("bob", "dora").unwrap();
    sim.ban("owner", "eve").unwrap();
    days(&mut sim, 2);
    let bobs = *sim
        .engine("bob")
        .unwrap()
        .chain(general(&sim))
        .last()
        .unwrap();
    sim.partition(&[&["server", "alice", "carl", "bob"], &["owner"]])
        .unwrap();
    sim.restart("server").unwrap();
    while !sim
        .engine("server")
        .unwrap()
        .chain(general(&sim))
        .contains(&bobs)
    {
        sim.step();
    }
    // What it signed in that moment is lost with it.
    sim.crash("server", false).unwrap();
    sim.run(5);
    sim.restart("server").unwrap();
    days(&mut sim, 5);
    sim.heal();
    settle(&mut sim);
    assert!(
        sim.engine("owner")
            .unwrap()
            .chain(general(&sim))
            .contains(&bobs)
    );
    all_talk(&mut sim);
}

/// Two Commits by Bob reach the server at once. It orders both, not only
/// the last: each is a slot that somebody could still take.
#[test]
fn a_server_orders_every_commit_it_follows() {
    let mut sim = two_who_order(9232, 30);
    let g = general(&sim);
    sim.crash("server", true).unwrap();
    sim.partition(&[&["server"], &["owner"], &["bob"]]).unwrap();
    let before = sim.engine("bob").unwrap().chain(g).len();
    for who in ["dora", "eve"] {
        sim.ban("bob", who).unwrap();
        sim.run(100);
    }
    assert_eq!(sim.engine("bob").unwrap().chain(g).len(), before + 2);
    sim.heal();
    sim.restart("server").unwrap();
    settle(&mut sim);
    let store = sim.store("server").unwrap();
    let me = sim.identity("server").unwrap();
    let log = KeyLog::read(store);
    for c in sim.engine("server").unwrap().chain(g) {
        assert!(log.orders_for(&c).iter().any(|o| o.author == me));
    }
}

/// Bob shuts Carl out of the channel and lets him in again, without the
/// server. Its Commits win: there Carl never left, so nobody adds him. His
/// way back is the copy from before he was put out, twice in a row.
#[test]
fn somebody_put_out_on_a_branch_that_loses_is_in_again() {
    let (mut sim, _) = old_community(9233);
    let g = general(&sim);
    for round in ["once", "again"] {
        sim.partition(&[&["server", "owner", "alice"], &["bob", "carl"]])
            .unwrap();
        for who in [Some(&["owner", "bob", "alice"][..]), None] {
            sim.restrict("bob", "general", who).unwrap();
            sim.run(100);
            let inside = sim.engine("carl").unwrap().epoch(g).is_some();
            assert_eq!(inside, who.is_none());
        }
        days(&mut sim, 9);
        sim.heal();
        settle(&mut sim);
        these_talk(&mut sim, &ALL, round);
    }
}

/// Two Commits by Bob reach the server, but the connection goes before its
/// orders for them are back. Bob's app goes on alone, and so does the
/// server. Bob has to go back to after those two, which were his own, or his
/// app stays outside for good, with people in its group that were put out.
#[test]
fn a_connection_lost_before_the_servers_orders() {
    let mut sim = two_who_order(9234, 200);
    let g = general(&sim);
    let chain = |sim: &Sim, who: &str| sim.engine(who).unwrap().chain(g);
    let apart: [&[&str]; 2] = [&["server", "owner", "alice", "carl"], &["bob"]];
    sim.partition(&apart).unwrap();
    for who in ["dora", "eve"] {
        sim.ban("bob", who).unwrap();
        sim.run(100);
    }
    let bobs = chain(&sim, "bob");
    // (Otherwise Bob could hear of the orders through the others.)
    sim.partition(&[&["server", "bob"], &["owner", "alice", "carl"]])
        .unwrap();
    while chain(&sim, "server") != bobs {
        sim.step();
    }
    sim.partition(&apart).unwrap();
    days(&mut sim, 9);
    sim.ban("owner", "carl").unwrap();
    days(&mut sim, 9);
    let store = sim.store("bob").unwrap();
    let me = sim.identity("server").unwrap();
    let log = KeyLog::read(store);
    let known = |c: &EntryId| log.orders_for(c).iter().any(|o| o.author == me);
    assert!(
        !known(&bobs[bobs.len() - 2]),
        "the orders were quicker: no test"
    );
    sim.heal();
    settle(&mut sim);
    these_talk(&mut sim, &["server", "owner", "alice", "bob"], "together");
}

/// Each of `who` writes, and each of them reads all of it once.
fn these_talk(sim: &mut Sim, who: &[&str], about: &str) {
    let texts: Vec<String> = who.iter().map(|w| format!("{w}, {about}")).collect();
    for (w, text) in who.iter().zip(&texts) {
        post(sim, w, text);
    }
    settle(sim);
    let log = sim.channel("general").unwrap();
    for w in who {
        let there = sim.texts(w, &log).unwrap();
        for text in &texts {
            assert_eq!(
                there.iter().filter(|t| *t == text).count(),
                1,
                "{w}: {text}"
            );
        }
    }
}

/// Bob, an admin with a changed app, orders a Commit, and the server goes
/// on from it. When nobody has a copy from before any more, he orders
/// another for the same slot, with a lower ID.
#[test]
fn an_admin_cannot_replace_a_commit_the_server_followed() {
    let (mut sim, _) = old_community(9224);
    let g = general(&sim);
    let saved = sim.saved_engine("bob").unwrap();
    let (epoch, prev) = {
        let chain = sim.engine("bob").unwrap().chain(g);
        (chain.len() as u64, chain.last().copied())
    };
    // From the state before it, as often as he likes.
    let ordered = |sim: &mut Sim, below: Option<EntryId>| loop {
        let mut old = sim.load_engine(&saved).unwrap();
        let key = sim.author("bob").unwrap().key();
        let body = old.adversarial_commit(g, key, &[], Some(epoch), Some(prev));
        let commit = sim.key_entry("bob", &body.unwrap()).unwrap();
        if below.is_none_or(|b| commit < b) {
            let order = Body::MlsOrder(MlsOrder {
                group: g.group_ref(&sim.community()),
                epoch,
                commit,
            });
            sim.key_entry("bob", &order).unwrap();
            return commit;
        }
    };
    let first = ordered(&mut sim, None);
    sim.run(100);
    let servers = |sim: &Sim| sim.engine("server").unwrap().chain(g);
    assert!(servers(&sim).contains(&first));
    days(&mut sim, 4);
    let second = ordered(&mut sim, Some(first));
    sim.run(100);
    assert!(sim.store("server").unwrap().get(&second).is_some());
    assert!(servers(&sim).contains(&first));
    // His own app is lost by what he did. The others put him out and go on.
    sim.ban("owner", "bob").unwrap();
    settle(&mut sim);
    these_talk(&mut sim, &["server", "owner", "alice", "carl"], "after bob");
}

/// Bob's app takes Carl out while the server is down, and everything goes
/// on from that Commit. Then Bob isn't an admin any more, or is banned.
#[test]
fn a_demoted_admins_commit_still_counts() {
    for (seed, ban) in [(9225, false), (9226, true)] {
        let (mut sim, _) = old_community(seed);
        sim.crash("server", true).unwrap();
        sim.partition(&[&["server"], &["owner"], &["alice"], &["bob"]])
            .unwrap();
        sim.ban("bob", "carl").unwrap();
        sim.run(400);
        let bobs = sim.engine("bob").unwrap().chain(general(&sim));
        sim.partition(&[&["server", "bob"], &["owner"], &["alice"]])
            .unwrap();
        sim.restart("server").unwrap();
        sim.run(400);
        let servers = sim.engine("server").unwrap().chain(general(&sim));
        assert!(servers.starts_with(&bobs));
        sim.heal();
        settle(&mut sim);
        let mut left = vec!["server", "owner", "alice"];
        if ban {
            sim.ban("owner", "bob").unwrap();
        } else {
            sim.set_role("owner", "bob", Role::Member).unwrap();
            left.push("bob");
        }
        settle(&mut sim);
        these_talk(&mut sim, &left, "after that");
        days(&mut sim, 9);
        settle(&mut sim);
        these_talk(&mut sim, &left, "a week later");
    }
}

/// The same with no server there at all when Bob is demoted.
#[test]
fn a_demoted_admins_commit_counts_without_a_server_too() {
    let (mut sim, _) = old_community(9227);
    sim.crash("server", true).unwrap();
    // (The owner isn't there either, or would order it as well.)
    sim.partition(&[&["owner"], &["alice", "bob"]]).unwrap();
    sim.ban("bob", "carl").unwrap();
    sim.run(400);
    sim.heal();
    sim.run(100);
    sim.set_role("owner", "bob", Role::Member).unwrap();
    sim.run(400);
    these_talk(&mut sim, &["owner", "alice", "bob"], "server down");
    sim.restart("server").unwrap();
    settle(&mut sim);
    these_talk(&mut sim, &["server", "owner", "alice", "bob"], "server up");
}

/// The server is out of reach for an hour only, and the owner's app is the
/// one that stays away.
#[test]
fn an_hour_without_the_server_is_enough() {
    let mut sim = two_who_order(9228, 200);
    sim.partition(&[&["server", "alice", "carl"], &["owner"], &["bob"]])
        .unwrap();
    sim.ban("bob", "dora").unwrap();
    sim.ban("owner", "eve").unwrap();
    sim.run(3600);
    sim.partition(&[&["server", "alice", "carl", "bob"], &["owner"]])
        .unwrap();
    days(&mut sim, 5);
    sim.heal();
    settle(&mut sim);
    all_talk(&mut sim);
}

/// Bob's Commit reaches the server first, so it stands. The owner's ban
/// stands as well: it is in the membership log, and the next Commit
/// carries it out.
#[test]
fn a_ban_by_the_owner_stands_when_an_admins_commit_was_first() {
    let mut sim = two_who_order(9229, 30);
    let g = general(&sim);
    sim.partition(&[&["server", "alice", "carl"], &["owner"], &["bob"], &["eve"]])
        .unwrap();
    sim.ban("bob", "dora").unwrap();
    sim.ban("owner", "eve").unwrap();
    sim.run(100);
    let chain = |sim: &Sim, who: &str| sim.engine(who).unwrap().chain(g);
    let bobs = *chain(&sim, "bob").last().unwrap();
    let owners = *chain(&sim, "owner").last().unwrap();
    assert_ne!(bobs, owners);
    sim.partition(&[&["server", "alice", "carl", "bob"], &["owner"], &["eve"]])
        .unwrap();
    sim.run(100);
    // Eve is still in: the server hasn't heard of the ban.
    let has = |sim: &Sim, name: &str| {
        let id = sim.identity(name).unwrap();
        let leaves = sim.engine("server").unwrap().leaves(g);
        leaves.iter().any(|l| l.identity == id)
    };
    assert!(has(&sim, "eve") && !has(&sim, "dora"));
    let mut eve = sim.load_engine(&sim.saved_engine("eve").unwrap()).unwrap();
    sim.heal();
    settle(&mut sim);
    let servers = chain(&sim, "server");
    assert!(servers.contains(&bobs) && !servers.contains(&owners));
    assert!(!has(&sim, "eve") && !has(&sim, "dora"));
    all_talk(&mut sim);
    // Eve gets all that was ever sent, and can't open it.
    let store = sim.store("server").unwrap();
    let key = sim.author("eve").unwrap().key();
    for _ in 0..3 {
        eve.step(store, key, T0 + sim.now() * 1000 + 30 * DAY);
    }
    let log = sim.channel("general").unwrap();
    for e in sim.log_entries("server", &log).unwrap() {
        assert!(eve.open(store, &e).is_none());
    }
}

/// Two servers, and the first is cut off for nine days while the second
/// orders and states Commits. What the first has ordered then wins.
#[test]
fn the_second_servers_word_is_not_the_last() {
    let mut sim = SimBuilder::new(9230)
        .mls()
        .member("alice", Role::Member)
        .member("bob", Role::Admin)
        .member("carl", Role::Member)
        .backup_server("backup")
        .build();
    settle(&mut sim);
    for _ in 0..20 {
        sim.skip_clock(10 * DAY);
        settle(&mut sim);
    }
    let there = ["owner", "alice", "bob", "backup"];
    // What the first has ordered the second leaves alone.
    assert_eq!(sim.orders_by("server", "backup").unwrap(), 0);
    sim.partition(&[&["server"], &["owner", "alice", "bob", "carl", "backup"]])
        .unwrap();
    days(&mut sim, 1);
    sim.ban("owner", "carl").unwrap();
    days(&mut sim, 8);
    let g = general(&sim);
    let chain = |who: &str| sim.engine(who).unwrap().chain(g);
    assert_ne!(chain("server"), chain("backup"));
    sim.heal();
    settle(&mut sim);
    these_talk(&mut sim, &there, "one chain again");
}

/// Bob wrote while he was alone. Back again, he can't seal that anew at
/// once, and closes the app for four days in just that moment.
#[test]
fn what_was_written_alone_survives_four_days_closed() {
    let limits = Limits {
        want_batch: 4,
        max_entries_per_request: 4,
        max_inflight_per_peer: 1,
        ..Limits::default()
    };
    let (mut sim, _) = old_community_with(9231, limits);
    let g = general(&sim);
    let log = sim.channel("general").unwrap();
    sim.partition(&[&everybody_but(&["bob"]), &["bob"]])
        .unwrap();
    days(&mut sim, 15);
    // He hears of this before he has the Commit for it, and until then he
    // mustn't write.
    sim.ban("owner", "carl").unwrap();
    days(&mut sim, 5);
    let text = "written alone";
    post(&mut sim, "bob", text);
    sim.run(20);
    sim.heal();
    let waits = |sim: &Sim| {
        let e = sim.engine("bob").unwrap();
        let sendable = e.sendable(sim.store("bob").unwrap(), &log).is_ok();
        e.secret_count().1 > 0 && !sendable
    };
    for _ in 0..500 {
        if waits(&sim) {
            break;
        }
        sim.step();
    }
    assert!(waits(&sim), "he could do it at once: no test");
    sim.crash("bob", true).unwrap();
    sim.skip_clock(4 * DAY);
    sim.run(40);
    sim.restart("bob").unwrap();
    settle(&mut sim);
    assert!(sim.engine("bob").unwrap().epoch(g).is_some());
    for who in ["server", "owner", "alice", "bob"] {
        let there = sim.texts(who, &log).unwrap();
        assert_eq!(there.iter().filter(|t| *t == text).count(), 1, "{who}");
    }
}

/// Like [`random_absences_leave_nobody_outside`], but the server is away at
/// times too, and the owner's and Bob's app change who is in a channel and
/// ban people meanwhile.
#[test]
fn random_absences_of_the_server_leave_nobody_outside() {
    let n = pooch_sim::cases(40).div_ceil(10).max(1);
    let list = if std::env::var(pooch_sim::scenario::SEED_ENV).is_ok() {
        pooch_sim::seeds(0, 1)
    } else {
        let mut rng = SimRng::new(0x5E44);
        (0..n).map(|_| rng.next_u64()).collect()
    };
    for seed in list {
        let _g = SeedGuard::new(
            "alone::random_absences_of_the_server_leave_nobody_outside",
            seed,
        );
        random_absences_of_the_server(seed);
    }
}

fn random_absences_of_the_server(seed: u64) {
    let mut rng = SimRng::new(seed);
    let mut sim = SimBuilder::new(seed)
        .mls()
        .channel("side")
        .member("alice", Role::Member)
        .member("bob", Role::Admin)
        .member("carl", Role::Member)
        .member("dora", Role::Member)
        .member("eve", Role::Member)
        .build();
    settle(&mut sim);
    for _ in 0..if rng.chance(500) { 3 } else { 20 } {
        sim.skip_clock(10 * DAY);
        settle(&mut sim);
    }
    let mut victims = vec!["dora", "eve"];
    for _ in 0..5 {
        let mut split: Vec<Vec<&str>> = vec![Vec::new(); 4];
        for who in ALL {
            split[rng.index(4)].push(who);
        }
        let refs: Vec<&[&str]> = split.iter().map(Vec::as_slice).collect();
        let down = rng.chance(500);
        if down {
            sim.crash("server", true).unwrap();
        }
        sim.partition(&refs).unwrap();
        for _ in 0..1 + rng.below(12) {
            let who = if rng.chance(500) { "owner" } else { "bob" };
            match rng.below(10) {
                0 if !victims.is_empty() => {
                    let _ = sim.ban(who, victims.remove(0));
                }
                1 => {
                    let one = ["alice", "carl"][rng.index(2)];
                    let _ = sim.restrict(who, "side", Some(&["owner", "bob", one]));
                }
                2 => {
                    let _ = sim.restrict(who, "side", None);
                }
                _ => {}
            }
            days(&mut sim, 1);
        }
        if down {
            sim.restart("server").unwrap();
        }
    }
    sim.heal();
    settle(&mut sim);
    these_talk(&mut sim, &ALL, "at the end");
    // Never two orders by the server for one slot.
    let log = KeyLog::read(sim.store("server").unwrap());
    let me = sim.identity("server").unwrap();
    let mut slots = std::collections::BTreeSet::new();
    for o in log.orders.values().flatten().filter(|o| o.author == me) {
        let c = &log.commits[&o.commit];
        assert!(slots.insert((c.group, c.epoch, c.prev)), "{o:?}");
    }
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
