//! Key packages expire after 12 weeks. Whoever is in a community for longer
//! can still be added to new channels and direct messages, and people can
//! still join a community that is older.
//!
//! The clock is moved forward, so this takes no longer than other tests.

#![allow(clippy::unwrap_used)]

use pooch_group::GroupKind;
use pooch_log::CommunityStore;
use pooch_sim::{Author, Sim, SimBuilder, SimError};
use pooch_wire::body::{
    Blob, Body, ChannelCreate, ChannelSet, DeviceChange, KeyBlob, KeyPackageBody, Message,
    MlsCommit, MlsOrder, Role,
};
use pooch_wire::codec::Dec;
use pooch_wire::{EntryId, Kind, LogId, SignedEntry};

const DAY: u64 = 24 * 3_600_000;

fn settle(sim: &mut Sim) {
    sim.run_until_quiet(4000).unwrap();
    sim.check_converged().unwrap();
    sim.check_groups().unwrap();
}

fn days_pass(sim: &mut Sim, days: u64) {
    sim.skip_clock(days * DAY);
}

fn pack(seed: u64) -> Sim {
    let mut sim = SimBuilder::new(seed)
        .mls()
        .member("alice", Role::Member)
        .member("bob", Role::Member)
        .member("dave", Role::Member)
        .pending("dave")
        .build();
    settle(&mut sim);
    sim
}

fn post(sim: &mut Sim, who: &str, log: LogId, text: &str) {
    let text = text.into();
    let body = Body::Message(Message {
        text,
        ..Message::default()
    });
    match sim.post_body(who, log, body) {
        Ok(_) | Err(SimError::Queued(_)) => {}
        Err(e) => panic!("{who}: {e}"),
    }
}

fn reads(sim: &Sim, who: &str, log: LogId, text: &str) -> bool {
    sim.texts(who, &log).unwrap().iter().any(|t| t == text)
}

fn new_channel(sim: &mut Sim, name: &str) -> LogId {
    new_channel_by(sim, "owner", name)
}

fn new_channel_by(sim: &mut Sim, who: &str, name: &str) -> LogId {
    let body = Body::ChannelCreate(ChannelCreate {
        name: name.into(),
        topic: String::new(),
    });
    sim.act(who, body).unwrap()
}

fn packages_of(sim: &Sim, who: &str) -> usize {
    let key = sim.author(who).unwrap().key().public();
    let entries = sim.store("server").unwrap().key_entries();
    let own = entries
        .iter()
        .filter(|e| e.entry().kind == Kind::KEY_PACKAGE && e.entry().device == key);
    own.count()
}

#[test]
fn a_direct_message_opens_after_months() {
    let mut sim = pack(9001);
    days_pass(&mut sim, 100);
    settle(&mut sim);
    let dm = sim.open_dm("alice", &["bob"]).unwrap();
    settle(&mut sim);
    post(&mut sim, "alice", dm, "still there?");
    settle(&mut sim);
    assert!(reads(&sim, "bob", dm, "still there?"));
}

#[test]
fn a_new_channel_has_everybody_after_months() {
    let mut sim = pack(9002);
    days_pass(&mut sim, 100);
    settle(&mut sim);
    let log = new_channel(&mut sim, "late");
    settle(&mut sim);
    post(&mut sim, "alice", log, "a new place");
    settle(&mut sim);
    for who in ["owner", "bob", "server"] {
        assert!(reads(&sim, who, log, "a new place"), "{who}");
    }
}

/// The members' leaves in the groups are as old as the community.
#[test]
fn somebody_can_join_after_months() {
    let mut sim = pack(9003);
    days_pass(&mut sim, 100);
    settle(&mut sim);
    sim.add_member("owner", "dave").unwrap();
    settle(&mut sim);
    let general = sim.channel("general").unwrap();
    post(&mut sim, "alice", general, "welcome dave");
    settle(&mut sim);
    assert!(reads(&sim, "dave", general, "welcome dave"));
}

/// Away for as long as an old key package may still be used: it is, and
/// opens what was made with it although it has expired since.
#[test]
fn a_device_that_was_away_uses_its_old_key_package() {
    let mut sim = pack(9004);
    sim.partition(&[&["server", "owner", "alice", "dave"], &["bob"]])
        .unwrap();
    days_pass(&mut sim, 50);
    sim.run(100);
    let log = new_channel(&mut sim, "while-away");
    sim.run(200);
    post(&mut sim, "alice", log, "you missed this");
    sim.run(200);
    days_pass(&mut sim, 150);
    sim.heal();
    settle(&mut sim);
    assert!(reads(&sim, "bob", log, "you missed this"));
}

/// The same, but it was on all the time and only had no connection.
#[test]
fn a_device_without_a_connection_keeps_its_old_key_package() {
    let mut sim = pack(9007);
    sim.partition(&[&["server", "owner", "alice", "dave"], &["bob"]])
        .unwrap();
    days_pass(&mut sim, 50);
    sim.run(100);
    let log = new_channel(&mut sim, "while-away");
    sim.run(200);
    post(&mut sim, "alice", log, "you missed this");
    for _ in 0..15 {
        days_pass(&mut sim, 10);
        sim.run(20);
    }
    assert_eq!(sim.engine("bob").unwrap().key_packages_kept(), 2);
    sim.heal();
    settle(&mut sim);
    assert!(reads(&sim, "bob", log, "you missed this"));
}

/// Away for longer than its key package lasts: it is added once it is back
/// and has published a new one.
#[test]
fn a_device_that_was_away_for_long_is_added_when_it_is_back() {
    let mut sim = pack(9005);
    sim.partition(&[&["server", "owner", "alice", "dave"], &["bob"]])
        .unwrap();
    days_pass(&mut sim, 200);
    sim.run(100);
    let log = new_channel(&mut sim, "long-after");
    sim.run(200);
    sim.heal();
    settle(&mut sim);
    post(&mut sim, "alice", log, "there you are");
    settle(&mut sim);
    assert!(reads(&sim, "bob", log, "there you are"));
}

#[test]
fn a_device_makes_a_new_one_every_four_weeks_and_not_more_often() {
    let mut sim = pack(9006);
    assert_eq!(packages_of(&sim, "alice"), 1);
    for day in 1..=365 {
        days_pass(&mut sim, 1);
        sim.run(3);
        if day == 27 {
            settle(&mut sim);
            assert_eq!(packages_of(&sim, "alice"), 1);
        }
    }
    settle(&mut sim);
    // The server's own device too: its own statements count.
    for who in ["alice", "owner", "server"] {
        // The simulated days are a little longer than a day.
        let made = packages_of(&sim, who);
        assert!((13..=14).contains(&made), "{who}: {made}");
        // The old private keys go.
        let kept = sim.engine(who).unwrap().key_packages_kept();
        assert!((4..=5).contains(&kept), "{who}: {kept}");
    }
}

/// `who` signs statements of its own while it has no connection. They don't
/// show that anybody else has the new key packages.
fn alone_with_statements_of_its_own(seed: u64, who: &str, others: &[&str]) {
    let mut sim = SimBuilder::new(seed)
        .mls()
        .member("alice", Role::Member)
        .member("bob", Role::Admin)
        .build();
    settle(&mut sim);
    sim.partition(&[others, &[who]]).unwrap();
    days_pass(&mut sim, 50);
    sim.run(100);
    let log = new_channel_by(&mut sim, others[1], "while-away");
    sim.run(200);
    post(&mut sim, "alice", log, "you missed this");
    for _ in 0..15 {
        days_pass(&mut sim, 10);
        sim.run(40);
    }
    let me = sim.identity(who).unwrap();
    let store = sim.store(who).unwrap();
    assert!(store.statements().any(|s| s.signer == me));
    assert_eq!(sim.engine(who).unwrap().key_packages_kept(), 2, "{who}");
    sim.heal();
    sim.run_until_quiet(4000).unwrap();
    assert!(reads(&sim, who, log, "you missed this"), "{who}");
}

#[test]
fn an_admin_without_a_connection_keeps_the_old_key_package() {
    alone_with_statements_of_its_own(9010, "bob", &["server", "owner", "alice"]);
}

#[test]
fn an_owner_without_a_connection_keeps_the_old_key_package() {
    alone_with_statements_of_its_own(9011, "owner", &["server", "bob", "alice"]);
}

/// The server looks at every leaf of every channel at every step. It must
/// not check all the key packages that were ever published each time.
#[test]
fn a_published_key_package_is_checked_once() {
    let mut sim = pack(9012);
    for _ in 0..13 {
        days_pass(&mut sim, 29);
        settle(&mut sim);
    }
    assert_eq!(packages_of(&sim, "alice"), 14);
    // One that is no key package at all doesn't cost more either.
    let junk = KeyPackageBody {
        key_package: vec![7; 40],
    };
    sim.key_entry("bob", &Body::KeyPackage(junk)).unwrap();
    settle(&mut sim);
    let checked = |sim: &Sim| sim.engine("server").unwrap().packages_checked();
    let before = checked(&sim);
    assert!(before > 0);
    sim.run(2);
    assert_eq!(checked(&sim) - before, 0);
    // Nor does it keep Bob out of anything.
    let log = new_channel(&mut sim, "new");
    settle(&mut sim);
    post(&mut sim, "alice", log, "hello bob");
    settle(&mut sim);
    assert!(reads(&sim, "bob", log, "hello bob"));
}

/// Alice writes 50 Commits for the direct message of Bob and Carl, each as
/// if she knew another state of the community. Whoever orders for it, the
/// server and the owner's app, may work each state out once, not at every
/// step.
#[test]
fn junk_for_a_dm_is_looked_at_once() {
    let (mut sim, dm) = junk_in_a_dm(50, 0);
    settle(&mut sim);
    sim.run(200);
    let states = |sim: &Sim, who: &str| sim.engine(who).unwrap().states_worked_out();
    for who in ["server", "owner"] {
        let before = states(&sim, who);
        // Each had its turn: a real one after them doesn't wait for good.
        assert!(before >= 50, "{who}: {before}");
        sim.run(5);
        assert_eq!(states(&sim, who) - before, 0, "{who}");
    }
    // After a start it is spread over some steps.
    let saved = sim.saved_engine("server").unwrap();
    let mut e = sim.load_engine(&saved).unwrap();
    let store = sim.store("server").unwrap();
    let key = sim.author("server").unwrap().key();
    let now = pooch_sim::T0 + sim.now() * 1000;
    e.step(store, key, now);
    assert!(e.states_worked_out() <= 8, "{}", e.states_worked_out());
    // Nor does it keep anybody out of anything.
    post(&mut sim, "bob", dm, "hello carl");
    settle(&mut sim);
    assert!(reads(&sim, "carl", dm, "hello carl"));
}

/// A direct message of Bob and Carl with `junk` Commits by Alice for its
/// next slot, each citing another state of the membership log, after `more`
/// entries that make that log longer.
fn junk_in_a_dm(junk: usize, more: usize) -> (Sim, LogId) {
    let mut sim = SimBuilder::new(9019)
        .mls()
        .member("alice", Role::Member)
        .member("bob", Role::Member)
        .member("carl", Role::Member)
        .build();
    settle(&mut sim);
    let dm = sim.open_dm("bob", &["carl"]).unwrap();
    settle(&mut sim);
    let kind = sim.group_of("bob", &dm).unwrap();
    let mut heads = Vec::new();
    for i in 0..more + junk {
        let name = format!("general {i}");
        heads.push(sim.rename("owner", "general", &name).unwrap());
        if i % 50 == 49 {
            settle(&mut sim);
        }
    }
    settle(&mut sim);
    // One that would be good if it were Bob's.
    let body = sim.rogue_commit("bob", kind, &[], None).unwrap();
    let (c, keys) = (sim.community(), sim.store("alice").unwrap().key_log());
    for h in &heads[more..] {
        let parents = sim.store("alice").unwrap().heads(&keys);
        let alice = sim.author_mut("alice").unwrap();
        let e = alice.sign(c, keys, &body, &parents, &[*h], pooch_sim::T0);
        sim.inject("alice", &e).unwrap();
    }
    (sim, dm)
}

/// How long one step of the server's engine takes with 100 junk Commits in
/// a direct message, and with a longer membership log.
/// `cargo test -p pooch-sim --release --test key_packages -- --ignored --nocapture`
#[test]
#[ignore = "a measurement, for a release build"]
fn time_of_a_step_with_junk() {
    // (The server takes some 500 at once from one person.)
    for more in [0, 350] {
        let (mut sim, _) = junk_in_a_dm(100, more);
        settle(&mut sim);
        let mut e = sim
            .load_engine(&sim.saved_engine("server").unwrap())
            .unwrap();
        let store = sim.store("server").unwrap();
        let key = sim.author("server").unwrap().key();
        let now = pooch_sim::T0 + sim.now() * 1000;
        let mut took = Vec::new();
        for _ in 0..60 {
            let t = std::time::Instant::now();
            e.step(store, key, now);
            took.push(t.elapsed());
        }
        let first: std::time::Duration = took.iter().take(30).sum();
        let worst = took.iter().max().unwrap();
        let mut late = took[30..].to_vec();
        late.sort();
        println!(
            "{more} entries more: the first 30 steps {first:.1?}, the slowest {worst:.1?}, later {:.2?} each",
            late[15]
        );
    }
}

/// Alice, whose tablet adds a phone that nobody has heard of. `cited`
/// entries of the membership log are there for it to cite.
fn a_tablet_adds_a_phone(cited: usize) -> (Sim, Author, SignedEntry) {
    let mut sim = SimBuilder::new(9023)
        .mls()
        .member("alice", Role::Member)
        .device("tablet", "alice")
        .member("bob", Role::Member)
        .build();
    settle(&mut sim);
    for i in 0..cited {
        sim.rename("owner", "general", &format!("general {i}"))
            .unwrap();
    }
    settle(&mut sim);
    let key = pooch_sim::key_from("9023/phone");
    let device = key.public();
    let phone = Author::new_device(key, sim.identity("alice").unwrap());
    let store = sim.store("tablet").unwrap().clone();
    let tablet = sim.author_mut("tablet").unwrap();
    let add = Body::DeviceAdd(DeviceChange { device });
    let add = tablet.membership(&store, &add, pooch_sim::T0);
    (sim, phone, add)
}

/// `n` small entries for the key log by `phone`, each citing that it was
/// added and two other entries of the membership log, late ones first: the
/// more is in their past, the longer it takes. Every other one is a Commit
/// that nobody orders.
fn small_ones(
    phone: &mut Author,
    store: &CommunityStore,
    add: EntryId,
    n: usize,
) -> Vec<SignedEntry> {
    let (c, keys) = (store.community(), store.key_log());
    let older = store.display_order(&c).unwrap();
    let older = older.into_iter().rev().filter(|id| *id != add);
    let older: Vec<EntryId> = older.collect();
    let pairs = (0..older.len()).flat_map(|i| (0..i).map(move |j| (i, j)));
    let mut parents = store.heads(&keys);
    let mut out = Vec::new();
    for (k, (i, j)) in pairs.take(n).enumerate() {
        let data = k.to_le_bytes().to_vec();
        let body = if k % 2 == 0 {
            Body::KeyBlob(KeyBlob { data })
        } else {
            Body::MlsCommit(MlsCommit {
                group: c,
                epoch: 0,
                prev: None,
                commit: Blob::Inline(data),
                welcome: None,
            })
        };
        let mut heads = vec![add, older[i], older[j]];
        heads.sort();
        let e = phone.sign(c, keys, &body, &parents, &heads, pooch_sim::T0);
        parents = vec![e.id()];
        out.push(e);
    }
    assert_eq!(out.len(), n);
    out
}

/// Alice's stolen tablet adds a phone, which writes 200 small entries for
/// the key log, each as if it knew another state of the community. Then the
/// tablet is removed by somebody who hadn't heard of the phone, so that it
/// never was a device of hers. Nobody works out any of those states: the
/// entries stay in the log, and it would be all of them at every start.
#[test]
fn entries_by_a_device_that_never_counted_cost_nothing() {
    let (mut sim, mut phone, add) = a_tablet_adds_a_phone(25);
    let c = sim.community();
    let before = sim.store("alice").unwrap().heads(&c);
    let start = sim.now();
    sim.inject("tablet", &add).unwrap();
    let small = small_ones(&mut phone, sim.store("tablet").unwrap(), add.id(), 200);
    for e in &small {
        sim.inject("tablet", e).unwrap();
    }
    let last = small.last().unwrap().id();
    while !sim.store("server").unwrap().contains(&last) {
        sim.step();
        assert!(sim.now() < start + 150, "too late for the removal");
    }
    // An order by somebody whose orders don't count changes nothing.
    for e in small.iter().filter(|e| e.entry().kind == Kind::MLS_COMMIT) {
        let order = Body::MlsOrder(MlsOrder {
            group: c,
            epoch: 0,
            commit: e.id(),
        });
        sim.key_entry("bob", &order).unwrap();
    }
    let device = sim.author("tablet").unwrap().key().public();
    let alice = sim.author_mut("alice").unwrap();
    let remove = Body::DeviceRemove(DeviceChange { device });
    let remove = alice.sign(c, c, &remove, &before, &[], pooch_sim::T0);
    sim.inject("alice", &remove).unwrap();
    sim.run(200);
    for who in ["server", "bob"] {
        let store = sim.store(who).unwrap();
        assert!(store.contains(&last) && store.contains(&remove.id()));
        let view = store.membership();
        let (id, phone) = (phone.id(), phone.key().public());
        assert!(!view.device_valid_at(&id, &phone, &view.heads()));
        // And after a start.
        let fresh = store.clone();
        let mut e = sim.load_engine(&sim.saved_engine(who).unwrap()).unwrap();
        let now = pooch_sim::T0 + sim.now() * 1000;
        e.step(&fresh, sim.author(who).unwrap().key(), now);
        let states = (store.old_states(), fresh.old_states());
        assert!(states.0 <= 8 && states.1 <= 8, "{who}: {states:?}");
    }
}

/// Entries by the owner until `store` has `n` in its membership log.
fn grow(sim: &mut Sim, store: &mut CommunityStore, n: usize) {
    let channel = sim.channel("general").unwrap();
    let owner = sim.author_mut("owner").unwrap();
    while store.membership().entries().len() < n {
        let name = Some(format!("general {}", store.membership().entries().len()));
        let body = Body::ChannelSet(ChannelSet {
            channel,
            name,
            topic: None,
        });
        let e = owner.membership(store, &body, pooch_sim::T0);
        store.insert_signed(e).unwrap();
    }
}

/// `n` Commits by Alice for the next slot of #general that nobody takes,
/// each citing all of the membership log and one more entry of it. With
/// `signed`, only what they do is wrong: they put Bob out.
fn junk_for_general(
    sim: &mut Sim,
    store: &CommunityStore,
    n: usize,
    signed: bool,
) -> Vec<SignedEntry> {
    let (c, keys) = (store.community(), store.key_log());
    let kind = GroupKind::Channel(sim.channel("general").unwrap());
    let body = sim.rogue_commit("alice", kind, &["bob"], None).unwrap();
    let Body::MlsCommit(good) = body else {
        unreachable!()
    };
    let commit = match signed {
        true => good.commit.clone(),
        false => Blob::Inline(vec![7; 100]),
    };
    let body = Body::MlsCommit(MlsCommit { commit, ..good });
    let heads = store.heads(&c);
    let older = store.display_order(&c).unwrap();
    let older = older.into_iter().filter(|id| !heads.contains(id));
    let mut parents = store.heads(&keys);
    let alice = sim.author_mut("alice").unwrap();
    let mut out = Vec::new();
    for id in older.take(n) {
        let mut heads = heads.clone();
        heads.push(id);
        heads.sort();
        let e = alice.sign(c, keys, &body, &parents, &heads, pooch_sim::T0);
        parents = vec![e.id()];
        out.push(e);
    }
    assert_eq!(out.len(), n);
    out
}

/// Alice writes 50 Commits for the next slot of #general that are wrong,
/// each as if she knew another state of the community. The server, which
/// can check them, works out a few states at a time and goes on answering
/// people; and what comes after them has its turn.
#[test]
fn junk_for_a_channel_is_looked_at_in_turns() {
    for (signed, all) in [(false, 0), (true, 50)] {
        let mut sim = SimBuilder::new(9027)
            .mls()
            .member("alice", Role::Member)
            .member("bob", Role::Member)
            .build();
        settle(&mut sim);
        for i in 0..50 {
            sim.rename("owner", "general", &format!("general {i}"))
                .unwrap();
        }
        settle(&mut sim);
        let store = sim.store("server").unwrap().clone();
        for e in junk_for_general(&mut sim, &store, 50, signed) {
            sim.inject("server", &e).unwrap();
        }
        let states = |sim: &Sim| sim.engine("server").unwrap().states_worked_out();
        let first = states(&sim);
        for _ in 0..20 {
            let before = states(&sim);
            sim.step();
            let new = states(&sim) - before;
            assert!(new <= 8, "signed: {signed}, {new} in one step");
        }
        assert_eq!(states(&sim) - first, all, "signed: {signed}");
        sim.ban("owner", "bob").unwrap();
        settle(&mut sim);
        let kind = GroupKind::Channel(sim.channel("general").unwrap());
        let leaves = sim.engine("server").unwrap().leaves(kind);
        assert_eq!(leaves.len(), 3, "server, owner and alice");
    }
}

/// How long the server takes for 1,000 wrong Commits in a channel, with
/// 1,100 and with 2,000 entries in the membership log.
/// `cargo test -p pooch-sim --release --test key_packages -- --ignored --nocapture`
#[test]
#[ignore = "a measurement, for a release build"]
fn time_of_junk_in_a_channel() {
    for (signed, long) in [(false, 1_100), (true, 1_100), (false, 2_000), (true, 2_000)] {
        let mut sim = SimBuilder::new(9029)
            .mls()
            .member("alice", Role::Member)
            .member("bob", Role::Member)
            .build();
        settle(&mut sim);
        let mut store = sim.store("server").unwrap().clone();
        grow(&mut sim, &mut store, long);
        for e in junk_for_general(&mut sim, &store, 1_000, signed) {
            store.insert_signed(e).unwrap();
        }
        let saved = sim.saved_engine("server").unwrap();
        let mut e = sim.load_engine(&saved).unwrap();
        let key = sim.author("server").unwrap().key();
        let now = pooch_sim::T0 + sim.now() * 1000;
        let mut took = Vec::new();
        for _ in 0..200 {
            let t = std::time::Instant::now();
            e.step(&store, key, now);
            took.push(t.elapsed());
        }
        let all: std::time::Duration = took.iter().sum();
        println!(
            "signed: {signed}, {long} in the membership log: slowest step {:.1?}, last {:.1?}, 200 steps {all:.1?}, {} old states",
            took.iter().max().unwrap(),
            took[199],
            e.states_worked_out()
        );
    }
}

/// How long the first step of an app takes after a start, with 1,000 and
/// with 5,000 such entries and 2,000 in the membership log.
/// `cargo test -p pooch-sim --release --test key_packages -- --ignored --nocapture`
#[test]
#[ignore = "a measurement, for a release build"]
fn time_of_a_start_with_entries_that_never_counted() {
    let (mut sim, mut phone, add) = a_tablet_adds_a_phone(25);
    let mut store = sim.store("bob").unwrap().clone();
    let c = store.community();
    let before = store.heads(&c);
    store.insert_signed(add.clone()).unwrap();
    grow(&mut sim, &mut store, 1_999);
    let device = sim.author("tablet").unwrap().key().public();
    let alice = sim.author_mut("alice").unwrap();
    let remove = Body::DeviceRemove(DeviceChange { device });
    let remove = alice.sign(c, c, &remove, &before, &[], pooch_sim::T0);
    let small = small_ones(&mut phone, &store, add.id(), 5_000);
    for n in [0, 1_000, 5_000] {
        let mut store = store.clone();
        for e in &small[..n] {
            store.insert_signed(e.clone()).unwrap();
        }
        store.insert_signed(remove.clone()).unwrap();
        let mut e = sim.load_engine(&sim.saved_engine("bob").unwrap()).unwrap();
        let bob = sim.author("bob").unwrap().key();
        let now = pooch_sim::T0 + sim.now() * 1000;
        let mut took = Vec::new();
        for _ in 0..6 {
            let t = std::time::Instant::now();
            e.step(&store, bob, now);
            took.push(t.elapsed());
        }
        let (all, old) = (store.membership().entries().len(), store.old_states());
        println!(
            "{n} entries, {all} in the membership log: first step {:.1?}, then {:.1?}, {old} old states",
            took[0], took[5]
        );
    }
}

/// How long one step of the server's engine takes with 20 devices in 5
/// channels, each with 1 and with 14 key packages.
/// `cargo test -p pooch-sim --release --test key_packages -- --ignored --nocapture`
#[test]
#[ignore = "a measurement, for a release build"]
fn time_of_a_step() {
    let mut b = SimBuilder::new(9100).mls();
    for c in ["general", "b", "c", "d", "e"] {
        b = b.channel(c);
    }
    for i in 0..18 {
        b = b.member(&format!("m{i}"), Role::Member);
    }
    let mut sim = b.build();
    settle(&mut sim);
    let mut skipped = 0;
    for packages in 1..=14 {
        assert_eq!(packages_of(&sim, "m0"), packages);
        if packages == 1 || packages == 14 {
            let mut e = sim
                .load_engine(&sim.saved_engine("server").unwrap())
                .unwrap();
            e.set_config(pooch_group::Config {
                history: Some(pooch_group::HistoryPolicy::Everything),
                ..pooch_group::Config::default()
            });
            let store = sim.store("server").unwrap();
            let key = sim.author("server").unwrap().key();
            let now = pooch_sim::T0 + sim.now() * 1000 + skipped;
            let mut took = Vec::new();
            for _ in 0..21 {
                let t = std::time::Instant::now();
                assert!(e.step(store, key, now).is_empty());
                took.push(t.elapsed());
            }
            let first = took.remove(0);
            took.sort();
            println!(
                "{packages} packages each: first step {first:.1?}, then {:.1?} (median of 20), {:.1?} to {:.1?}",
                took[10], took[0], took[19]
            );
        }
        days_pass(&mut sim, 29);
        skipped += 29 * DAY;
        settle(&mut sim);
    }
}

/// The private keys of `who`'s key packages, oldest first.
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

fn oldest_private(sim: &Sim, who: &str) -> Vec<u8> {
    privates(sim, who).swap_remove(0)
}

/// Whether `data` has the key `private`, as it is or the way openmls's
/// values are stored (JSON: a list of numbers).
fn has_key(data: &[u8], private: &[u8]) -> bool {
    let list: Vec<String> = private.iter().map(u8::to_string).collect();
    let list = list.join(",").into_bytes();
    let has = |x: &[u8]| data.windows(x.len()).any(|w| w == x);
    has(private) || has(&list)
}

/// What the groups of `who` have on disk, copies for rolling back included.
fn group_records(sim: &Sim, who: &str) -> Vec<(Vec<u8>, Vec<u8>)> {
    let all = sim.engine(who).unwrap().records();
    all.into_iter()
        .filter(|(k, _)| k.starts_with(b"g/"))
        .map(|(k, v)| (k, v.to_vec()))
        .collect()
}

#[test]
fn a_group_keeps_no_private_key_of_a_key_package() {
    let mut sim = pack(9013);
    let key = oldest_private(&sim, "bob");
    // Where it belongs, in both forms.
    let all = sim.engine("bob").unwrap().records();
    assert!(has_key(&all[&b"p"[..]], &key));
    let mut stored = all.iter().filter(|(k, _)| k.starts_with(b"k/"));
    assert!(stored.any(|(_, v)| has_key(v, &key)));
    // A Commit after joining: there is a copy for rolling back as well.
    sim.add_member("owner", "dave").unwrap();
    settle(&mut sim);
    let mine = group_records(&sim, "bob");
    let copies = mine.iter().filter(|(k, _)| k[34..].starts_with(b"/n/"));
    assert!(copies.count() > 0);
    for (k, v) in &mine {
        assert!(!has_key(v, &key), "{}", String::from_utf8_lossy(&k[34..]));
    }
}

/// The first key package's private key is gone after some months, and the
/// groups that were joined with it still work: after a restart, for
/// following a removal, and for rolling back after a split.
#[test]
fn old_private_keys_are_gone_and_the_groups_still_work() {
    let mut sim = SimBuilder::new(9014)
        .mls()
        .backup_server("backup")
        .member("alice", Role::Member)
        .member("bob", Role::Member)
        .member("carl", Role::Member)
        .member("dave", Role::Member)
        .member("erin", Role::Member)
        .pending("dave")
        .pending("erin")
        .build();
    settle(&mut sim);
    let key = oldest_private(&sim, "bob");
    assert!(has_key(&sim.saved_engine("bob").unwrap(), &key));
    for _ in 0..20 {
        days_pass(&mut sim, 10);
        settle(&mut sim);
    }
    assert!(!has_key(&sim.saved_engine("bob").unwrap(), &key));

    sim.crash("bob", true).unwrap();
    sim.run(5);
    sim.restart("bob").unwrap();
    settle(&mut sim);
    let general = sim.channel("general").unwrap();
    sim.ban("owner", "carl").unwrap();
    settle(&mut sim);
    post(&mut sim, "alice", general, "without carl");
    settle(&mut sim);
    assert!(reads(&sim, "bob", general, "without carl"));

    let kind = sim.group_of("bob", &general).unwrap();
    sim.partition(&[
        &["server", "owner", "alice", "dave"],
        &["backup", "bob", "erin"],
    ])
    .unwrap();
    sim.run(5);
    sim.add_member("owner", "dave").unwrap();
    sim.add_member("backup", "erin").unwrap();
    sim.run(200);
    let lost = sim.engine("bob").unwrap().chain(kind);
    assert_ne!(sim.engine("owner").unwrap().chain(kind), lost);
    sim.heal();
    settle(&mut sim);
    assert_ne!(sim.engine("bob").unwrap().chain(kind), lost);
    post(&mut sim, "alice", general, "together again");
    settle(&mut sim);
    assert!(reads(&sim, "bob", general, "together again"));
}

/// Bob's clock is three days ahead. For three days after he has made a new
/// key package nobody else may use it yet, but the one before still counts,
/// for adding him and for the keys to what was said before.
#[test]
fn whoever_adds_takes_the_newest_key_package_that_is_valid() {
    let mut sim = pack(9015);
    sim.set_clock_ahead("bob", 3 * DAY as i64).unwrap();
    let general = sim.channel("general").unwrap();
    sim.restrict("owner", "general", Some(&["owner", "alice"]))
        .unwrap();
    settle(&mut sim);
    post(&mut sim, "alice", general, "before bob was let in");
    days_pass(&mut sim, 26);
    settle(&mut sim);
    assert_eq!(packages_of(&sim, "bob"), 2);
    let log = new_channel(&mut sim, "new");
    sim.restrict("owner", "general", None).unwrap();
    settle(&mut sim);
    post(&mut sim, "alice", log, "hello bob");
    settle(&mut sim);
    assert!(reads(&sim, "bob", log, "hello bob"));
    assert!(reads(&sim, "bob", general, "before bob was let in"));
}

/// The server has contradicted itself (its folder was put back from a copy,
/// say), and nobody takes its statements any more. That its Commits come
/// after a key package shows as well that the server has it.
#[test]
fn a_server_whose_statements_do_not_count_still_gets_key_packages() {
    let mut sim = pack(9018);
    sim.fork_server(&[&["owner", "alice"], &["bob"]], &[0, 0])
        .unwrap();
    sim.run(20);
    let general = sim.channel("general").unwrap();
    for i in 0..4 {
        post(&mut sim, "alice", general, &format!("a{i}"));
        post(&mut sim, "bob", general, &format!("b{i}"));
        sim.run(20);
    }
    assert!(!sim.fork_proofs("alice").unwrap().is_empty());
    sim.unfork_server().unwrap();
    let before = packages_of(&sim, "alice");
    for _ in 0..14 {
        days_pass(&mut sim, 8);
        sim.run(100);
    }
    assert!(packages_of(&sim, "alice") > before + 1);
    let late = new_channel(&mut sim, "late");
    sim.run(200);
    post(&mut sim, "alice", late, "in time");
    sim.run(200);
    assert!(reads(&sim, "owner", late, "in time"));
}

/// Alice adds Bob without a connection, with the last key package she knows
/// of. It has expired when her Commit reaches him.
#[test]
fn a_commit_that_comes_after_the_expiry_still_works() {
    let mut sim = pack(9016);
    days_pass(&mut sim, 20);
    settle(&mut sim);
    sim.partition(&[&["server", "owner", "bob", "dave"], &["alice"]])
        .unwrap();
    for _ in 0..63 {
        days_pass(&mut sim, 1);
        sim.run(5);
    }
    let dm = sim.open_dm("alice", &["bob"]).unwrap();
    sim.run(50);
    post(&mut sim, "alice", dm, "written on the train");
    // Four weeks after the expiry, less a day.
    for _ in 0..28 {
        days_pass(&mut sim, 1);
        sim.run(5);
    }
    sim.heal();
    settle(&mut sim);
    assert!(reads(&sim, "bob", dm, "written on the train"));
}

/// Alice's clock says 2030 for a moment.
#[test]
fn a_clock_that_jumped_ahead_does_not_stop_the_deletion() {
    let mut sim = pack(9017);
    days_pass(&mut sim, 10);
    settle(&mut sim);
    let key = oldest_private(&sim, "alice");
    sim.set_clock_ahead("alice", 4 * 365 * DAY as i64).unwrap();
    sim.run(40);
    sim.set_clock_ahead("alice", 0).unwrap();
    settle(&mut sim);
    assert_eq!(packages_of(&sim, "alice"), 3);
    // Not at once either: this is the one that others know.
    let made = privates(&sim, "alice");
    assert_eq!((made.len(), &made[0]), (3, &key));
    let has = |sim: &Sim, key: &[u8]| has_key(&sim.saved_engine("alice").unwrap(), key);
    for n in 1..=40 {
        days_pass(&mut sim, 5);
        settle(&mut sim);
        // 16 weeks after it was made, whatever came next.
        assert_eq!(has(&sim, &key), 10 + n * 5 < 112, "{n}");
    }
    // The one from 2030 too, and not in 2030.
    assert!(!has(&sim, &made[1]) && !has(&sim, &made[2]));
    let kept = sim.engine("alice").unwrap().key_packages_kept();
    assert!((4..=5).contains(&kept), "{kept}");
}

/// And the other way round: it says 2005 for a moment. What others may
/// still use stays.
#[test]
fn a_clock_that_fell_back_deletes_nothing_too_early() {
    let mut sim = pack(9018);
    days_pass(&mut sim, 10);
    settle(&mut sim);
    let key = oldest_private(&sim, "alice");
    sim.set_clock_ahead("alice", -20 * 365 * DAY as i64)
        .unwrap();
    sim.run(40);
    sim.set_clock_ahead("alice", 0).unwrap();
    settle(&mut sim);
    days_pass(&mut sim, 30);
    settle(&mut sim);
    assert!(has_key(&sim.saved_engine("alice").unwrap(), &key));
    let log = new_channel(&mut sim, "after");
    settle(&mut sim);
    post(&mut sim, "bob", log, "still here");
    settle(&mut sim);
    assert!(reads(&sim, "alice", log, "still here"));
}
