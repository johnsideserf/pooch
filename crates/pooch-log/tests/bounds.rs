//! What one person can make every device work out or keep (the review of the
//! limits against junk). The time limits are generous: before the fixes,
//! each of these took many times as long.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::time::{Duration, Instant};

use common::*;
use pooch_auth::MembershipView;
use pooch_log::{CommunityStore, StatementLimits};
use pooch_wire::body::*;
use pooch_wire::statement::{HeadsStatement, LogHeads};
use pooch_wire::{Hash, LogId, SignedEntry};

/// An ID that is nobody's.
fn made_up(kind: u8, n: u32) -> Hash {
    let mut b = [kind; 32];
    b[1..5].copy_from_slice(&n.to_be_bytes());
    Hash(b)
}

fn next(
    by: &Person,
    c: Hash,
    prev: Option<&HeadsStatement>,
    logs: Vec<LogHeads>,
) -> HeadsStatement {
    let seq = prev.map_or(1, |p| p.seq + 1);
    HeadsStatement::sign(&by.key, c, by.id, seq, prev.map(HeadsStatement::id), logs)
}

/// `logs` logs that don't exist, then a statement for each of `changes`,
/// which it names for the membership log.
fn junk_statements(
    by: &Person,
    c: Hash,
    real: Hash,
    logs: u32,
    changes: impl Iterator<Item = Hash>,
) -> Vec<HeadsStatement> {
    let list = |head: Hash| {
        let one = |n| LogHeads {
            log: made_up(0, n),
            heads: Vec::new(),
        };
        let mut all: Vec<LogHeads> = (0..logs).map(one).collect();
        all.push(LogHeads {
            log: c,
            heads: vec![head],
        });
        all
    };
    let mut out = vec![next(by, c, None, list(real))];
    for change in changes {
        let s = next(by, c, out.last(), list(change));
        out.push(s);
    }
    out
}

fn listed(s: &CommunityStore) -> usize {
    s.statements().map(|s| s.logs.len()).sum()
}

/// An admin's app lists logs that don't exist, and heads that never come.
/// Every message then made every device look all of it up again.
#[test]
fn an_admins_statements_cost_little() {
    let (mut w, _owner, alice, _bob, carol, ch) = community();
    let c = w.community;
    let nobodys = (0..200).map(|n| made_up(1, n));
    for s in junk_statements(&alice, c, ch, 20_000, nobodys) {
        w.store.add_statement(s);
    }
    let on = w.store.heads(&c);
    let start = Instant::now();
    let mut last = Vec::new();
    for n in 0..40 {
        last = vec![w.say(&carol, ch, &format!("m{n}"), &last, &on)];
    }
    let took = start.elapsed();
    println!("40 messages: {took:?}, {} logs listed", listed(&w.store));
    assert!(took < Duration::from_secs(2), "{took:?}");
    assert!(listed(&w.store) < 100_000, "{}", listed(&w.store));
}

/// The same with lists that are just short enough to be taken: what is kept
/// of them is limited by how long they are together, and one chain of an
/// admin's pushes nothing out of another's.
#[test]
fn many_short_statements_stay_within_bounds() {
    let (mut w, owner, alice, _bob, carol, ch) = community();
    let c = w.community;
    let server = w.identity(90, &[ch]);
    let joined = w.add(&owner, &server, &[server.id]);
    let servers = vec![server.id];
    let on = w.mem(&owner, Body::ServerList(ServerList { servers }), &[joined]);
    let msg = w.say(&carol, ch, "hi", &[], &[on]);
    // The server's own: one that waits for an entry nobody has yet.
    let body = Body::Message(Message {
        text: "later".into(),
        ..Message::default()
    });
    let later = w.sign(&carol.key, carol.id, ch, &body, &[msg], &[on], None, None);
    let row = |log, heads| LogHeads { log, heads };
    let first = next(&server, c, None, vec![row(c, vec![on]), row(ch, vec![msg])]);
    let second = next(
        &server,
        c,
        Some(&first),
        vec![row(c, vec![on]), row(ch, vec![later.id()])],
    );
    // And one that has dropped what the first listed: a fork.
    let bad = next(&server, c, Some(&second), vec![row(c, vec![on])]);
    w.store.add_statement(first.clone());
    w.store.add_statement(second.clone());
    let mut changes = Vec::new();
    let mut last = on;
    for n in 0..1_500 {
        let body = Body::ProfileSet(ProfileSet {
            name: format!("Alice {n}"),
            avatar: None,
        });
        last = w.mem(&alice, body, &[last]);
        changes.push(last);
    }
    let start = Instant::now();
    // As many again name something that nobody has: few of those are kept.
    let nobodys = (0..1_500).map(|n| made_up(1, n));
    let all = changes.into_iter().chain(nobodys);
    for s in junk_statements(&alice, c, on, 1_000, all) {
        w.store.add_statement(s);
    }
    println!("3,000 short ones: {:?}", start.elapsed());
    assert!(listed(&w.store) < 2_000_000, "{}", listed(&w.store));
    assert!(listed(&w.store) > 100_000, "honest ones have room");
    let start = Instant::now();
    let mut last = vec![msg];
    for n in 0..40 {
        last = vec![w.say(&carol, ch, &format!("m{n}"), &last, &[on])];
    }
    assert!(start.elapsed() < Duration::from_secs(2));
    // The server's checks are still there.
    assert!(w.store.has_statement(&first.id()));
    w.store.insert(later.bytes()).unwrap();
    assert!(w.store.statement_forks().is_empty());
    w.store.add_statement(bad.clone());
    assert_eq!(w.store.statement_forks().len(), 1);
    // Nothing more is taken of that chain.
    let more = next(&server, c, Some(&bad), vec![row(c, vec![on])]);
    let before = w.store.statement_ids();
    w.store.add_statement(more.clone());
    assert!(!w.store.has_statement(&more.id()));
    assert_eq!(w.store.statement_ids(), before);
}

/// Somebody who just joined has none of the community's logs, and hears of
/// 3,000 threads at once. From an admin they take that once they have most
/// of them.
#[test]
fn whoever_is_new_takes_the_servers_long_list() {
    let (mut w, owner, alice, _bob, _carol, ch) = community();
    let c = w.community;
    let server = w.identity(90, &[ch]);
    let on = w.add(&owner, &server, &[server.id]);
    let servers = vec![server.id];
    let on = w.mem(&owner, Body::ServerList(ServerList { servers }), &[on]);
    let list = |many: u32| {
        let one = |n| LogHeads {
            log: made_up(0, n),
            heads: vec![made_up(1, n)],
        };
        let mut all: Vec<LogHeads> = (0..many).map(one).collect();
        all.push(LogHeads {
            log: c,
            heads: vec![on],
        });
        all
    };
    for (who, many, taken) in [
        (&server, 3_000, true),
        (&server, 24_000, true),
        (&server, 30_000, false),
        (&alice, 900, true),
        (&alice, 3_000, false),
    ] {
        let mut store = w.store.clone();
        let s = next(who, c, None, list(many));
        store.add_statement(s.clone());
        assert_eq!(store.has_statement(&s.id()), taken, "{many}");
        // What was kept from before has the same limits.
        let mut store = w.store.clone();
        store.restore_statements(vec![pooch_wire::statement::StatementDelta::new(&s, None)]);
        assert_eq!(store.has_statement(&s.id()), taken, "{many} from disk");
    }
}

/// A line of changes to the membership log.
fn line(n: u32) -> (World, Vec<SignedEntry>) {
    let (mut w, owner) = World::new();
    let log = w.community;
    let mut on = w.genesis();
    let mut all = vec![w.entries[0].clone()];
    for i in 0..n {
        let body = Body::ProfileSet(ProfileSet {
            name: format!("Ana {i}"),
            avatar: None,
        });
        let e = w.sign(&owner.key, owner.id, log, &body, &[on], &[], None, None);
        on = e.id();
        all.push(e);
    }
    (w, all)
}

/// Starting the app, or joining: who may do what is worked out once, not
/// again for every entry.
#[test]
fn a_long_history_is_worked_out_once() {
    let (_, all) = line(1000);
    let start = Instant::now();
    MembershipView::build(all.clone()).unwrap();
    let once = start.elapsed();
    let start = Instant::now();
    let mut s = CommunityStore::new(all[0].bytes()).unwrap();
    for e in &all[1..] {
        s.insert(e.bytes()).unwrap();
    }
    assert_eq!(s.membership().state().profiles.len(), 1);
    let took = start.elapsed();
    println!("1,000 entries: once {once:?}, a start {took:?}");
    assert!(took < 10 * once + Duration::from_secs(1), "{took:?}");
}

#[test]
#[ignore = "measures how long it takes; run it in a release build"]
fn how_long_a_start_takes() {
    for n in [500, 1000, 3000] {
        let (_, all) = line(n);
        let start = Instant::now();
        MembershipView::build(all.clone()).unwrap();
        let once = start.elapsed();
        let start = Instant::now();
        let mut s = CommunityStore::new(all[0].bytes()).unwrap();
        for e in &all[1..] {
            s.insert(e.bytes()).unwrap();
        }
        s.membership();
        println!(
            "{n} entries in a line: once {once:?}, a start {:?}",
            start.elapsed()
        );
    }
}

/// Carl's tablet, added by a phone that was removed at that moment. It never
/// counts for whoever knows both, and was his by what it cites itself. So
/// the server has to work out an old state of the community to judge what
/// it writes.
fn tablet(history: u32) -> (World, Person, LogId, Hash) {
    let (mut w, owner, _alice, _bob, carol, ch) = community();
    let mut on = ch;
    for i in 0..history {
        let body = Body::ProfileSet(ProfileSet {
            name: format!("Ana {i}"),
            avatar: None,
        });
        on = w.mem(&owner, body, &[on]);
    }
    let (phone, tablet) = (carol.device(120), carol.device(121));
    let on = w.add_device(&carol, &phone, &[on]);
    let x = w.add_device(&phone, &tablet, &[on]);
    w.remove_device(&carol, &phone, &[on]);
    (w, tablet, ch, x)
}

/// 100 channels, and something was written in each of them between two
/// changes of the membership. In three years 200 people make some 4,000 of
/// those (joining, leaving, devices, names). There is room for all that a
/// server states about them.
#[test]
fn what_an_honest_server_states_in_three_years_fits() {
    let (mut w, owner, .., ch) = community();
    let c = w.community;
    let server = w.identity(90, &[ch]);
    let mut on = w.add(&owner, &server, &[server.id]);
    let servers = vec![server.id];
    on = w.mem(&owner, Body::ServerList(ServerList { servers }), &[on]);
    let mut channels = Vec::new();
    for n in 0..100 {
        on = w.channel(&owner, &format!("room {n}"), &[on]);
        channels.push((on, on));
    }
    let mut last: Option<HeadsStatement> = None;
    let mut before = 0;
    for n in 0..30 {
        for (log, head) in &mut channels {
            let after: Vec<Hash> = [*head].into_iter().filter(|h| h != log).collect();
            *head = w.say(&owner, *log, "hello", &after, &[on]);
        }
        let old = on;
        let name = format!("Ana {n}");
        on = w.mem(
            &owner,
            Body::ProfileSet(ProfileSet { name, avatar: None }),
            &[on],
        );
        for at in [old, on] {
            let row = |(log, head): (LogId, Hash)| LogHeads {
                log,
                heads: vec![head],
            };
            let all = channels.iter().map(|c| row(*c)).chain([row((c, at))]);
            let s = next(&server, c, last.as_ref(), all.collect());
            w.store.add_statement(s.clone());
            last = Some(s);
        }
        if n == 9 {
            before = w.store.statement_cost(&server.id).0;
        }
    }
    let one = (w.store.statement_cost(&server.id).0 - before) / 20;
    println!("{one} bytes for each change");
    assert_eq!(w.store.statement_forks(), []);
    assert!(4_000 * one < StatementLimits::default().server, "{one}");
}

/// The owner has used their recovery code. Whether a device was theirs has to
/// be worked out for their statements then: once for all that list the same
/// membership heads.
#[test]
fn whose_a_device_was_is_worked_out_once() {
    let (mut w, owner, .., ch) = community();
    let c = w.community;
    let body = Body::IdentityRecover(IdentityRecover {
        next: key(253).public(),
        devices: Some(vec![owner.key.public()]),
    });
    let code = key(255);
    let back = w.sign(&code, owner.id, c, &body, &[ch], &[], None, None);
    let mut on = w.deliver(&back);
    let mut last: Option<HeadsStatement> = None;
    for n in 0..200 {
        if n % 50 == 0 {
            let name = format!("Ana {n}");
            let body = Body::ProfileSet(ProfileSet { name, avatar: None });
            on = w.mem(&owner, body, &[on]);
        }
        let row = |log, head| LogHeads {
            log,
            heads: vec![head],
        };
        let logs = vec![row(c, on), row(made_up(3, 0), made_up(4, n))];
        let s = next(&owner, c, last.as_ref(), logs);
        w.store.add_statement(s.clone());
        assert!(w.store.has_statement(&s.id()));
        last = Some(s);
    }
    assert_eq!(w.store.statement_cost(&owner.id).1, 4);
}

/// 200 messages that need the same old state need it once.
#[test]
fn an_old_state_is_worked_out_once() {
    let (mut w, tablet, ch, x) = tablet(300);
    let ask = |w: &mut World, n: u32| {
        let body = Body::Message(Message {
            text: format!("m{n}"),
            ..Message::default()
        });
        let e = w.sign(&tablet.key, tablet.id, ch, &body, &[], &[x], None, None);
        let start = Instant::now();
        assert_eq!(w.store.never_allowed(&e), None, "it was allowed then");
        start.elapsed()
    };
    let first = ask(&mut w, 0);
    let rest: Duration = (1..200).map(|n| ask(&mut w, n)).sum();
    println!("the first {first:?}, 199 more {rest:?}");
    assert!(rest < 20 * first + Duration::from_millis(100), "{rest:?}");
}
