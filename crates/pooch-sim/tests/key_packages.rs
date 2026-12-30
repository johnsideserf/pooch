//! Key packages expire after 12 weeks. Whoever is in a community for longer
//! can still be added to new channels and direct messages, and people can
//! still join a community that is older.
//!
//! The clock is moved forward, so this takes no longer than other tests.

#![allow(clippy::unwrap_used)]

use pooch_sim::{Sim, SimBuilder, SimError};
use pooch_wire::body::{Body, ChannelCreate, Message, Role};
use pooch_wire::{Kind, LogId};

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
    let body = Body::ChannelCreate(ChannelCreate {
        name: name.into(),
        topic: String::new(),
    });
    sim.act("owner", body).unwrap()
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
    // The simulated days are a little longer than a day.
    assert!((13..=14).contains(&packages_of(&sim, "alice")));
    // The old private keys go.
    let kept = sim.engine("alice").unwrap().key_packages_kept();
    assert!((3..=4).contains(&kept), "{kept}");
}
