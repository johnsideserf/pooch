//! Spike 8: anchoring through the store's statement book: who may sign,
//! which chain decides, forks, and what is kept durably.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::*;
use pooch_auth::ContentReason;
use std::collections::BTreeMap;
use std::sync::Arc;

use pooch_crypto::Signature;
use pooch_log::{EntryStatus, Invalid, Side, StatementAdded, StatementChange, StatementForkKind};
use pooch_wire::body::*;
use pooch_wire::statement::{HeadsStatement, LogHeads, StatementDelta};
use pooch_wire::{EntryId, Hash, LogId};

fn sign(
    by: &Person,
    community: Hash,
    seq: u64,
    prev: Option<&HeadsStatement>,
    logs: &[(LogId, &[EntryId])],
) -> HeadsStatement {
    HeadsStatement::sign(
        &by.key,
        community,
        by.id,
        seq,
        prev.map(HeadsStatement::id),
        logs.iter()
            .map(|(log, heads)| LogHeads {
                log: *log,
                heads: heads.to_vec(),
            })
            .collect(),
    )
}

/// Carol (a member) posts citing `ch` while alice bans her on the side.
fn ban_race() -> (World, Person, Person, Person, EntryId, EntryId, EntryId) {
    let (mut w, owner, alice, _bob, carol, ch) = community();
    let ban = w.ban(&alice, &carol, &[ch]);
    let msg = w.say(&carol, ch, "hi", &[], &[ch]);
    (w, owner, alice, carol, ch, ban, msg)
}

#[test]
fn only_sequencers_signatures_count() {
    let (mut w, _owner, _alice, carol, ch, ban, msg) = ban_race();
    let c = w.community;
    // Carol is a plain member: not a sequencer.
    let s = sign(&carol, c, 1, None, &[(c, &[ch])]);
    assert_eq!(w.store.add_statement(s), StatementAdded::NotSequencer);
    // A broken signature, or another community.
    let mut s = sign(&_alice, c, 1, None, &[(c, &[ch])]);
    s.sig = Signature([7; 64]);
    assert_eq!(w.store.add_statement(s), StatementAdded::Bad);
    let s = sign(&_alice, Hash([9; 32]), 1, None, &[(c, &[ch])]);
    assert_eq!(w.store.add_statement(s), StatementAdded::Bad);
    // Nothing decided.
    assert_eq!(w.status(&msg), EntryStatus::Pending);
    assert_eq!(w.store.anchor_side(&ban, &msg), Some(Side::Undecided));
}

#[test]
fn the_highest_priority_chain_decides() {
    // Two sequencers saw the race differently (split brain): the owner's
    // chain says the message came first, alice's says the ban did. The
    // owner ranks above alice, so on every replica the message stands.
    let (mut w, owner, alice, _carol, ch, ban, msg) = ban_race();
    let c = w.community;
    let a1 = sign(&alice, c, 1, None, &[(c, &[ch])]);
    let a2 = sign(&alice, c, 2, Some(&a1), &[(c, &[ban])]);
    let a3 = sign(&alice, c, 3, Some(&a2), &[(c, &[ban]), (ch, &[msg])]);
    let o1 = sign(&owner, c, 1, None, &[(c, &[ch]), (ch, &[msg])]);
    let o2 = sign(&owner, c, 2, Some(&o1), &[(c, &[ban]), (ch, &[msg])]);
    for s in [&a1, &a2, &a3] {
        w.store.add_statement(s.clone());
    }
    assert_eq!(
        w.status(&msg),
        EntryStatus::Invalid(Invalid::SeenAfter(ContentReason::NotAMember)),
        "alice's chain alone"
    );
    // Any order: the result once both chains are in is the same.
    for order in [[&o1, &o2], [&o2, &o1]] {
        let mut store = w.store.clone();
        store.add_statement(order[0].clone());
        store.add_statement(order[1].clone());
        // Its auth heads are all in the ban's past, so "before" is plain
        // valid (no concurrency to label).
        assert_eq!(store.status(&msg), Some(EntryStatus::Valid));
        assert_eq!(store.anchor_side(&ban, &msg), Some(Side::Before));
    }
}

/// What a statement covers is worked out once, but heads of it that were
/// missing can arrive: then it covers more, and it may be sure of more.
#[test]
fn heads_that_arrive_later_count() {
    let (w, owner, alice, _carol, ch, ban, msg) = ban_race();
    let c = w.community;
    let text = |t: &str| {
        Body::Message(Message {
            text: t.into(),
            ..Message::default()
        })
    };
    let mut w = w;
    let x = w.sign(
        &alice.key,
        alice.id,
        ch,
        &text("x"),
        &[msg],
        &[ch],
        None,
        None,
    );
    let y = w.sign(&alice.key, alice.id, ch, &text("y"), &[], &[ch], None, None);
    let elsewhere = Body::ChannelCreate(ChannelCreate {
        name: "more".into(),
        topic: String::new(),
    });
    let k = w.sign(&owner.key, owner.id, c, &elsewhere, &[ban], &[], None, None);
    let mut one = [x.id(), y.id()];
    one.sort();
    let cases: [(&[EntryId], _, _); 2] = [(&one, &x, Side::Before), (&[k.id()], &k, Side::After)];
    for (heads, arrives, side) in cases {
        let mut store = w.store.clone();
        let o1 = sign(&owner, c, 1, None, &[(c, &[ch]), (ch, heads)]);
        let o2 = sign(&owner, c, 2, Some(&o1), &[(c, &[ban]), (ch, heads)]);
        store.add_statement(o1);
        store.add_statement(o2);
        assert_eq!(store.anchor_side(&ban, &msg), Some(Side::Undecided));
        store.insert(arrives.bytes()).unwrap();
        assert_eq!(store.anchor_side(&ban, &msg), Some(side));
    }
}

#[test]
fn a_tie_falls_through_then_counts_as_after() {
    // The owner's chain first states the ban and the message together: no
    // order. Alice's chain is asked next; with nothing there either, the
    // message counts as after (the conservative side).
    let (mut w, owner, alice, _carol, ch, ban, msg) = ban_race();
    let c = w.community;
    w.statement(&owner, &[(c, &[ch])]);
    w.statement(&owner, &[(c, &[ban]), (ch, &[msg])]);
    assert_eq!(w.store.anchor_side(&ban, &msg), Some(Side::After));
    // Alice saw the message first: her chain breaks the tie.
    w.statement(&alice, &[(c, &[ch]), (ch, &[msg])]);
    w.statement(&alice, &[(c, &[ban]), (ch, &[msg])]);
    assert_eq!(w.store.anchor_side(&ban, &msg), Some(Side::Before));
}

#[test]
fn servers_come_first() {
    // A server in the server list outranks the owner as sequencer.
    let (mut w, owner, alice, _bob, carol, ch) = community();
    let c = w.community;
    let server = w.identity(90, &[ch]);
    let joined = w.add(&owner, &server, &[server.id]);
    let listed = w.mem(
        &owner,
        Body::ServerList(ServerList {
            servers: vec![server.id],
        }),
        &[joined],
    );
    let ban = w.ban(&alice, &carol, &[listed]);
    let msg = w.say(&carol, ch, "hi", &[], &[listed]);
    // The owner says ban first; the server says message first.
    w.statement(&owner, &[(c, &[listed])]);
    w.statement(&owner, &[(c, &[ban])]);
    assert_eq!(
        w.status(&msg),
        EntryStatus::Invalid(Invalid::SeenAfter(ContentReason::NotAMember))
    );
    w.statement(&server, &[(c, &[listed]), (ch, &[msg])]);
    w.statement(&server, &[(c, &[ban]), (ch, &[msg])]);
    assert_eq!(w.status(&msg), EntryStatus::Valid);
}

#[test]
fn a_forked_chain_counts_for_nothing() {
    let (mut w, owner, alice, _carol, ch, ban, msg) = ban_race();
    let c = w.community;
    // The owner's device signs two different statements with seq 2: one
    // that puts the message before the ban, one after.
    let o1 = sign(&owner, c, 1, None, &[(c, &[ch])]);
    let early = sign(&owner, c, 2, Some(&o1), &[(c, &[ch]), (ch, &[msg])]);
    let late = sign(&owner, c, 2, Some(&o1), &[(c, &[ban])]);
    for s in [&o1, &early, &late] {
        w.store.add_statement(s.clone());
    }
    let forks = w.store.statement_forks();
    assert_eq!(forks.len(), 1);
    assert_eq!(forks[0].kind, StatementForkKind::SameSeq);
    // Fork evidence is kept durably (and so synced).
    let ids = w.store.statement_ids();
    assert!(ids.contains(&early.id()) && ids.contains(&late.id()));
    // Nothing decided from the forked chain…
    assert_eq!(w.status(&msg), EntryStatus::Pending);
    // …so the next sequencer's chain decides.
    w.statement(&alice, &[(c, &[ch])]);
    w.statement(&alice, &[(c, &[ban])]);
    assert_eq!(
        w.status(&msg),
        EntryStatus::Invalid(Invalid::SeenAfter(ContentReason::NotAMember))
    );
}

#[test]
fn a_rollback_is_a_fork_once_the_entries_are_known() {
    let (mut w, owner, _alice, _carol, ch, ban, msg) = ban_race();
    let c = w.community;
    // seq 1 lists the message; seq 2 drops it (no longer in its heads).
    let o1 = sign(&owner, c, 1, None, &[(c, &[ch]), (ch, &[msg])]);
    let o2 = sign(&owner, c, 2, Some(&o1), &[(c, &[ban])]);
    w.store.add_statement(o2);
    w.store.add_statement(o1);
    let forks = w.store.statement_forks();
    assert_eq!(forks.len(), 1);
    assert_eq!(
        forks[0].kind,
        StatementForkKind::Rollback { log: ch, head: msg }
    );
    assert_eq!(w.status(&msg), EntryStatus::Pending);
}

/// What 2,000 membership changes in a community with 500 threads take on
/// disk: every change keeps two statements, and each names every thread.
#[test]
fn many_statements_that_name_many_logs_take_little_room() {
    let (mut w, owner, .., ch, _, _) = ban_race();
    let c = w.community;
    // By the community's server: nobody else keeps this many.
    let server = w.identity(90, &[ch]);
    let on = w.add(&owner, &server, &[server.id]);
    let servers = vec![server.id];
    let mut on = w.mem(&owner, Body::ServerList(ServerList { servers }), &[on]);
    let mut changes = Vec::new();
    for n in 0..2000 {
        let body = Body::ProfileSet(ProfileSet {
            name: format!("Name {n}"),
            avatar: None,
        });
        on = w.mem(&owner, body, &[on]);
        changes.push(on);
    }
    w.store.enable_statement_journal();
    let id = |a: u32, b: u32| {
        let mut h = [7; 32];
        h[..4].copy_from_slice(&a.to_be_bytes());
        h[4..8].copy_from_slice(&b.to_be_bytes());
        Hash(h)
    };
    // Nobody here has any of these messages, which nothing here needs.
    let mut said = vec![0; 500];
    let (mut whole, mut kept) = (0, BTreeMap::new());
    let mut last: Option<HeadsStatement> = None;
    for n in 0..4000u32 {
        said[n as usize * 7 % 500] = n;
        let mut logs = vec![LogHeads {
            log: c,
            heads: vec![changes[n as usize / 2]],
        }];
        logs.extend(said.iter().enumerate().map(|(log, last)| LogHeads {
            log: id(log as u32, 0),
            heads: vec![id(log as u32, 1 + last)],
        }));
        let (seq, prev) = (u64::from(n) + 1, last.as_ref().map(HeadsStatement::id));
        let s = HeadsStatement::sign(&server.key, c, server.id, seq, prev, logs);
        whole += s.encode().len();
        w.store.add_statement(s.clone());
        last = Some(s);
        for change in w.store.take_statement_changes() {
            match change {
                StatementChange::Keep(d) => kept.insert(d.id(), d.encode()),
                StatementChange::Drop(id) => kept.remove(&id),
                other => panic!("nothing had to go: {other:?}"),
            };
        }
    }
    let now: usize = kept.values().map(Vec::len).sum();
    let largest = kept.values().map(Vec::len).max().unwrap();
    println!("whole {whole} bytes, kept {now}, largest {largest}");
    assert!(kept.len() >= 3999, "{}", kept.len());
    assert!(now < whole / 50, "{now} of {whole}");
    // And in memory each list is there once.
    let shared = |a: &HeadsStatement, b: &HeadsStatement| {
        let same = a.logs.iter().zip(&b.logs);
        same.filter(|(a, b)| Arc::ptr_eq(a, b)).count()
    };
    let start = std::time::Instant::now();
    let mut store = deliver_in_order(&w.entries[0], &w.entries);
    let read = kept.values().map(|b| StatementDelta::decode(b).unwrap());
    store.restore_statements(read.collect());
    println!("read again in {:?}", start.elapsed());
    assert_eq!(store.statement_ids(), w.store.statement_ids());
    for store in [&store, &w.store] {
        let mut all: Vec<_> = store.statements().collect();
        all.sort_by_key(|s| s.seq);
        assert!(all.windows(2).all(|p| shared(p[0], p[1]) >= 498));
    }
}

#[test]
fn durable_statements_survive_a_restart() {
    let (mut w, owner, _alice, _carol, ch, ban, msg) = ban_race();
    let c = w.community;
    w.store.enable_statement_journal();
    // Quiet statements in between (same membership heads) are not kept.
    w.statement(&owner, &[(c, &[ch])]);
    w.statement(&owner, &[(c, &[ch])]);
    w.statement(&owner, &[(c, &[ch]), (ch, &[msg])]);
    w.statement(&owner, &[(c, &[ban]), (ch, &[msg])]);
    w.statement(&owner, &[(c, &[ban]), (ch, &[msg])]);
    let want = w.status(&msg);
    assert_eq!(want, EntryStatus::Valid);
    // Replay the journal into a set, as a disk log would.
    let mut kept: Vec<StatementDelta> = Vec::new();
    for change in w.store.take_statement_changes() {
        match change {
            StatementChange::Keep(s) => kept.push(*s),
            StatementChange::Drop(id) => kept.retain(|s| s.id() != id),
            other => panic!("nothing had to go: {other:?}"),
        }
    }
    let mut kept_ids: Vec<Hash> = kept.iter().map(StatementDelta::id).collect();
    kept_ids.sort();
    assert_eq!(kept_ids, w.store.statement_ids());
    // The chain's start (1), the boundary pair (3, 4) and the latest (5);
    // not the quiet 2.
    assert_eq!(kept.len(), 4);
    assert!(!kept.iter().any(|s| s.seq() == 2));
    // A restarted replica: entries from disk, then the kept statements.
    let mut store = deliver_in_order(&w.entries[0], &w.entries);
    store.restore_statements(kept);
    assert_eq!(store.statement_ids(), kept_ids);
    assert_eq!(store.status(&msg), Some(want));
}
