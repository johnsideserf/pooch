//! Statements whose lists are made to be slow or long: heads that aren't
//! heads, and so many statements that not all can be kept.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::time::{Duration, Instant};

use common::*;
use pooch_log::{CommunityStore, EntryStatus, Side, StatementAdded, StatementForkKind};
use pooch_wire::body::*;
use pooch_wire::statement::{HeadsStatement, LogHeads, StatementDelta};
use pooch_wire::{EntryId, Hash, LogId};

/// An ID that is nobody's.
fn made_up(kind: u8, n: u32) -> Hash {
    let mut b = [kind; 32];
    b[1..5].copy_from_slice(&n.to_be_bytes());
    Hash(b)
}

fn row(log: LogId, heads: &[EntryId]) -> LogHeads {
    let heads = heads.to_vec();
    LogHeads { log, heads }
}

/// The next statement of a chain.
fn next(
    by: &Person,
    c: Hash,
    prev: Option<&HeadsStatement>,
    logs: Vec<LogHeads>,
) -> HeadsStatement {
    let seq = prev.map_or(1, |p| p.seq + 1);
    HeadsStatement::sign(&by.key, c, by.id, seq, prev.map(HeadsStatement::id), logs)
}

fn whole(all: &[HeadsStatement]) -> Vec<StatementDelta> {
    all.iter().map(|s| StatementDelta::new(s, None)).collect()
}

// ------------------------------------------------ heads that aren't heads

/// Alice, an admin, lists the newer half of a long line, then the older
/// half, each with its tip, in turn. To compare the two kept every device
/// busy for a long time, for each such statement and again at every start.
#[test]
fn heads_that_arent_heads_cost_little() {
    let (mut w, _owner, alice, _bob, carol, ch) = community();
    let c = w.community;
    let on = w.store.heads(&c);
    let mut line: Vec<EntryId> = Vec::new();
    for n in 0..10_000 {
        let last = line.last().copied();
        line.push(w.say(&carol, ch, &format!("m{n}"), last.as_slice(), &on));
    }
    // A tip that is listed after nearly all the others.
    let body = |n: u32| {
        Body::Message(Message {
            text: format!("tip {n}"),
            ..Message::default()
        })
    };
    let last = [line[line.len() - 1]];
    let tip = (0..10_000)
        .map(|n| w.sign(&carol.key, carol.id, ch, &body(n), &last, &on, None, None))
        .find(|e| e.id().0[..2] == [0xff; 2] || e.id().0[0] == 0xff && e.id().0[1] > 0xf0)
        .expect("one of them");
    let tip = w.deliver(&tip);
    let (older, newer) = line.split_at(line.len() / 2);
    let mut all: Vec<HeadsStatement> = Vec::new();
    for n in 0..10 {
        let half = [newer, older][n % 2];
        let heads = [half, &[tip]].concat();
        let s = next(&alice, c, all.last(), vec![row(c, &on), row(ch, &heads)]);
        all.push(s);
    }
    let mut again = w.store.clone();
    let start = Instant::now();
    for s in &all {
        w.store.add_statement(s.clone());
    }
    let took = start.elapsed();
    println!("ten statements of 5,000 heads: {took:?}");
    assert!(took < Duration::from_secs(2), "{took:?}");
    let start = Instant::now();
    again.restore_statements(whole(&all));
    let took = start.elapsed();
    println!("the same from disk: {took:?}");
    assert!(took < Duration::from_secs(2), "{took:?}");
    // None of them counts, and nothing more is taken of that chain.
    for s in [&w.store, &again] {
        assert!(s.statements().count() <= 1);
        let kind = StatementForkKind::NotHeads { log: ch };
        assert_eq!(s.statement_forks()[0].kind, kind);
    }
}

/// Lists that are honest heads can be long too: 8,000 loose ends, and then
/// an answer to each of them.
#[test]
fn two_long_lists_of_heads_are_compared_quickly() {
    let (mut w, _owner, alice, _bob, carol, ch) = community();
    let c = w.community;
    let on = w.store.heads(&c);
    let ends: Vec<EntryId> = (0..8_000)
        .map(|n| w.say(&carol, ch, &format!("m{n}"), &[], &on))
        .collect();
    let first = next(&alice, c, None, vec![row(c, &on), row(ch, &ends)]);
    let answers: Vec<EntryId> = ends
        .iter()
        .map(|e| w.say(&carol, ch, "yes", &[*e], &on))
        .collect();
    let logs = vec![row(c, &on), row(ch, &answers)];
    let second = next(&alice, c, Some(&first), logs);
    let start = Instant::now();
    w.store.add_statement(first);
    w.store.add_statement(second);
    let took = start.elapsed();
    println!("8,000 ends and their answers: {took:?}");
    assert!(took < Duration::from_secs(1), "{took:?}");
    assert_eq!(w.store.statement_forks(), []);
}

/// With 500 membership changes and a statement for each, comparing the
/// statements after one more change costs next to nothing.
#[test]
fn comparing_statements_stays_quick() {
    let (mut w, owner, _alice, _bob, carol, ch) = community();
    let c = w.community;
    let mut on = ch;
    let mut last: Option<HeadsStatement> = None;
    for n in 0..500 {
        on = renamed(&mut w, &carol, n, on);
        let s = next(&owner, c, last.as_ref(), vec![row(c, &[on])]);
        w.store.add_statement(s.clone());
        last = Some(s);
    }
    let before = w.store.open_statement_ids().len();
    assert!(before > 490, "{before}");
    on = renamed(&mut w, &carol, 500, on);
    w.store.membership();
    let start = Instant::now();
    assert_eq!(w.store.open_statement_ids().len(), before);
    let took = start.elapsed();
    println!("500 statements after {on:?}: {took:?}");
    assert!(took < Duration::from_secs(1), "{took:?}");
}

/// Whatever comes first, the entries or the statement: the same.
#[test]
fn a_statement_with_heads_that_arent_heads_counts_for_nothing() {
    let (mut w, owner, alice, _bob, carol, ch) = community();
    let c = w.community;
    let one = w.say(&carol, ch, "one", &[], &[ch]);
    let two = w.say(&carol, ch, "two", &[one], &[ch]);
    let ban = w.ban(&alice, &carol, &[ch]);
    // The owner's say that both came before the ban.
    let first = next(&owner, c, None, vec![row(c, &[ch]), row(ch, &[one, two])]);
    let logs = vec![row(c, &[ban]), row(ch, &[two])];
    let second = next(&owner, c, Some(&first), logs);
    let both = [first.clone(), second.clone()];
    // Alice says that they came after it.
    let mine = next(&alice, c, None, vec![row(c, &[ch])]);
    let logs = vec![row(c, &[ban]), row(ch, &[two])];
    let theirs = next(&alice, c, Some(&mine), logs);
    let all = [both.to_vec(), vec![mine, theirs]].concat();
    let mut late = deliver_in_order(&w.entries[0], &[]);
    for s in &all {
        // (Whoever is new hears the statements first.)
        late.add_statement(s.clone());
    }
    for e in &w.entries {
        late.insert(e.bytes()).unwrap();
    }
    for s in &all {
        w.store.add_statement(s.clone());
        late.add_statement(s.clone());
    }
    let mut disk = deliver_in_order(&w.entries[0], &w.entries);
    disk.restore_statements(whole(&all));
    for (n, s) in [&w.store, &late, &disk].into_iter().enumerate() {
        let kind = StatementForkKind::NotHeads { log: ch };
        assert_eq!(s.statement_forks().len(), 1, "{n}");
        assert_eq!(s.statement_forks()[0].kind, kind, "{n}");
        // Alice had both at once, and the owner, who comes first, contradicts
        // themselves: nobody can tell.
        for id in [one, two] {
            assert_eq!(s.status(&id), Some(EntryStatus::Pending), "{n}");
        }
        assert!(s.has_statement(&first.id()), "{n}: the proof stays");
    }
}

// ----------------------------------------------- more than can be kept

/// A chain in which every statement lists 30,000 ends beside the ones of
/// the membership log, in a log that says nothing here.
struct Long {
    ends: Vec<EntryId>,
    all: Vec<HeadsStatement>,
}

impl Long {
    fn new() -> Long {
        let ends = (0..30_000).map(|n| made_up(7, n)).collect();
        let all = Vec::new();
        Long { ends, all }
    }

    fn state(&mut self, w: &mut World, by: &Person, on: &[EntryId], said: (LogId, &[EntryId])) {
        let logs = vec![
            row(w.community, on),
            row(said.0, said.1),
            row(made_up(8, 0), &self.ends),
        ];
        let s = next(by, w.community, self.all.last(), logs);
        w.store.add_statement(s.clone());
        self.all.push(s);
    }
}

fn renamed(w: &mut World, by: &Person, n: u32, on: EntryId) -> EntryId {
    let body = Body::ProfileSet(ProfileSet {
        name: format!("Name {n}"),
        avatar: None,
    });
    w.mem(by, body, &[on])
}

/// Bob writes something and is cut off after it, on every replica alike:
/// the store itself, and one that reads it from disk.
fn still_counts(w: &World, long: &Long, msg: &EntryId, why: &str) {
    assert_eq!(w.status(msg), EntryStatus::Valid, "{why}");
    let kept: Vec<Hash> = w.store.statement_ids();
    let kept = long.all.iter().filter(|s| kept.contains(&s.id()));
    let kept: Vec<HeadsStatement> = kept.cloned().collect();
    let mut again = deliver_in_order(&w.entries[0], &w.entries);
    again.restore_statements(whole(&kept));
    assert_eq!(
        again.status(msg),
        Some(EntryStatus::Valid),
        "{why}, from disk"
    );
}

/// Somebody makes the lists long and changes the membership log all the
/// time. Bob replaces his laptop then. What he had written on it still
/// counts, however much is stated after that.
#[test]
fn a_full_book_keeps_the_boundary_of_a_cut_off() {
    let (mut w, owner, alice, bob, carol, ch) = community();
    let laptop = bob.device(121);
    let mut on = w.add_device(&bob, &laptop, &[ch]);
    let mut long = Long::new();
    let mut n = 0;
    // (Without a server on the list there is an eighth of the room.)
    let mut fill =
        |w: &mut World, long: &mut Long, on: &mut EntryId, said: &[EntryId], many: u32| {
            for _ in 0..many {
                n += 1;
                *on = renamed(w, &carol, n, *on);
                long.state(w, &owner, &[*on], (ch, said));
            }
        };
    fill(&mut w, &mut long, &mut on, &[], 150);
    let msg = w.say(&laptop, ch, "hello", &[], &[on]);
    long.state(&mut w, &owner, &[on], (ch, &[msg]));
    on = w.remove_device(&bob, &laptop, &[on]);
    long.state(&mut w, &owner, &[on], (ch, &[msg]));
    fill(&mut w, &mut long, &mut on, &[msg], 5);
    still_counts(&w, &long, &msg, "a removed device");
    // Alice is banned, and comes back.
    let hers = w.say(&alice, ch, "hi", &[msg], &[on]);
    long.state(&mut w, &owner, &[on], (ch, &[hers]));
    on = w.ban(&owner, &alice, &[on]);
    long.state(&mut w, &owner, &[on], (ch, &[hers]));
    on = w.unban(&owner, &alice, &[on]);
    on = w.add(&owner, &alice, &[on]);
    long.state(&mut w, &owner, &[on], (ch, &[hers]));
    fill(&mut w, &mut long, &mut on, &[hers], 100);
    // More than are held for a while without being needed.
    for _ in 0..80 {
        long.state(&mut w, &owner, &[on], (ch, &[hers]));
    }
    still_counts(&w, &long, &msg, "a removed device, later");
    still_counts(&w, &long, &hers, "a ban, and back in");
    let kept: usize = w.store.statements().map(|s| s.logs.len()).sum();
    assert!(kept < 3 * 200, "{kept}: the rest goes");
}

/// An admin can't make everybody keep a list of a hundred thousand entries
/// that nobody has. The server's word is taken: whoever just joined has
/// nothing of what it lists.
#[test]
fn nobody_but_the_server_lists_very_much_that_isnt_here() {
    let (mut w, owner, _alice, _bob, _carol, ch) = community();
    let server = w.identity(90, &[ch]);
    let mut on = w.add(&owner, &server, &[server.id]);
    let servers = Body::ServerList(ServerList {
        servers: vec![server.id],
    });
    on = w.mem(&owner, servers, &[on]);
    let c = w.community;
    let ends: Vec<EntryId> = (0..100_000).map(|n| made_up(7, n)).collect();
    let mut says = |by: &Person, many: usize| {
        let logs = vec![row(c, &[on]), row(ch, &ends[..many])];
        w.store.add_statement(next(by, c, None, logs))
    };
    assert_eq!(says(&owner, 100_000), StatementAdded::TooLong);
    assert_eq!(says(&server, 100_000), StatementAdded::Kept);
    assert_eq!(says(&owner, 30_000), StatementAdded::Kept);
}

/// The larger bound is for whoever was ever on the server list: replacing
/// the server doesn't throw away what the old one had said.
#[test]
fn a_replaced_server_keeps_what_it_stated() {
    let (mut w, owner, _alice, bob, carol, ch) = community();
    let server = w.identity(90, &[ch]);
    let mut on = w.add(&owner, &server, &[server.id]);
    let servers = |id| Body::ServerList(ServerList { servers: vec![id] });
    on = w.role(&owner, &server, Role::Admin, &[on]);
    on = w.mem(&owner, servers(server.id), &[on]);
    let mut long = Long::new();
    for n in 0..200 {
        on = renamed(&mut w, &carol, n, on);
        long.state(&mut w, &server, &[on], (ch, &[]));
    }
    let before = w.store.statement_ids().len();
    on = w.mem(&owner, servers(owner.id), &[on]);
    long.state(&mut w, &server, &[on], (ch, &[]));
    long.state(&mut w, &server, &[on], (ch, &[]));
    assert!(w.store.statement_ids().len() >= before);
    let msg = w.say(&bob, ch, "hello", &[], &[on]);
    long.state(&mut w, &server, &[on], (ch, &[msg]));
    on = w.ban(&owner, &bob, &[on]);
    long.state(&mut w, &server, &[on], (ch, &[msg]));
    still_counts(&w, &long, &msg, "a ban");
}

/// Carol pauses her agent again and again, which are cut-offs too. When
/// even those don't all fit, hers go, and nobody else's.
#[test]
fn whoever_makes_the_most_cut_offs_loses_theirs_first() {
    let (mut w, owner, _alice, bob, carol, ch) = community();
    let agent = w.identity_with(95, Some(carol.id), &[ch]);
    let mut on = w.add(&owner, &agent, &[agent.id]);
    let laptop = bob.device(121);
    on = w.add_device(&bob, &laptop, &[on]);
    let mut long = Long::new();
    let flood = |w: &mut World, long: &mut Long, on: &mut EntryId, said: &[EntryId]| {
        for n in 0..150 {
            let agent = agent.id;
            let on_off = Body::AgentPause(AgentFlag {
                agent,
                on: n % 2 == 0,
            });
            *on = w.mem(&carol, on_off, &[*on]);
            long.state(w, &owner, &[*on], (ch, said));
        }
    };
    flood(&mut w, &mut long, &mut on, &[]);
    let msg = w.say(&laptop, ch, "hello", &[], &[on]);
    long.state(&mut w, &owner, &[on], (ch, &[msg]));
    on = w.remove_device(&bob, &laptop, &[on]);
    long.state(&mut w, &owner, &[on], (ch, &[msg]));
    flood(&mut w, &mut long, &mut on, &[msg]);
    still_counts(&w, &long, &msg, "Bob's laptop");
    let kept = w.store.statement_ids().len();
    assert!(kept < 140, "{kept}: there is a limit all the same");
}

/// The owner had said "after", and that is gone because it is more than is
/// kept. They can't put another statement in its place that says "before".
#[test]
fn what_had_to_go_isnt_replaced() {
    let (mut w, owner, _alice, bob, carol, ch) = community();
    let agents = [(95, &carol), (96, &bob)];
    let mut on = ch;
    let agents = agents.map(|(n, of)| {
        let agent = w.identity_with(n, Some(of.id), &[on]);
        on = w.add(&owner, &agent, &[agent.id]);
        agent
    });
    let phone = carol.device(121);
    on = w.add_device(&carol, &phone, &[on]);
    let mut long = Long::new();
    let ends = std::mem::take(&mut long.ends);
    let flood = |w: &mut World, long: &mut Long, on: &mut EntryId, who: usize, said: &[EntryId]| {
        for n in 0..[150, 130][who] {
            let agent = agents[who].id;
            let pause = Body::AgentPause(AgentFlag {
                agent,
                on: n % 2 == 0,
            });
            *on = w.mem([&carol, &bob][who], pause, &[*on]);
            long.state(w, &owner, &[*on], (ch, said));
        }
    };
    flood(&mut w, &mut long, &mut on, 0, &[]);
    let before = on;
    let msg = w.say(&phone, ch, "send money", &[], &[before]);
    let gone = w.remove_device(&carol, &phone, &[on]);
    on = gone;
    long.state(&mut w, &owner, &[on], (ch, &[]));
    assert_eq!(w.store.anchor_side(&gone, &msg), Some(Side::After));
    let at = long.all.len();
    // From here on the lists are long.
    long.ends = ends;
    long.state(&mut w, &owner, &[on], (ch, &[msg]));
    flood(&mut w, &mut long, &mut on, 1, &[msg]);
    // More than are held for a while without being needed.
    for _ in 0..80 {
        long.state(&mut w, &owner, &[on], (ch, &[msg]));
    }
    let said = [at - 2, at - 1].map(|n| long.all[n].clone());
    let held = said.iter().filter(|s| w.store.has_statement(&s.id()));
    assert_eq!(held.count(), 0, "they had to go");
    assert_ne!(w.store.anchor_side(&gone, &msg), Some(Side::Before));
    // Another pair, with the message, on top of the last that is still here.
    // The same after a start from disk.
    let kept: Vec<HeadsStatement> = w.store.statements().cloned().collect();
    let mut again = deliver_in_order(&w.entries[0], &w.entries);
    again.restore_statements(whole(&kept));
    for (n, store) in [&mut w.store, &mut again].into_iter().enumerate() {
        let first = long.all.iter().position(|s| !store.has_statement(&s.id()));
        let mut prev = long.all[first.unwrap() - 1].clone();
        for head in [before, gone] {
            let logs = vec![row(w.community, &[head]), row(ch, &[msg])];
            prev = next(&owner, w.community, Some(&prev), logs);
            store.add_statement(prev.clone());
            assert!(store.has_statement(&prev.id()));
        }
        assert_eq!(store.statement_forks(), []);
        assert_ne!(store.anchor_side(&gone, &msg), Some(Side::Before), "{n}");
    }
}

/// An order in which a device can hear of things: statements before the
/// entries that they list. The ban is kept all the same.
#[test]
fn a_boundary_is_known_as_one_once_its_entries_are_there() {
    let (mut w, owner, _alice, bob, carol, ch) = community();
    let mut long = Long::new();
    let mut on = ch;
    for n in 0..150 {
        on = renamed(&mut w, &carol, n, on);
        long.state(&mut w, &owner, &[on], (ch, &[]));
    }
    let msg = w.say(&bob, ch, "hello", &[], &[on]);
    long.state(&mut w, &owner, &[on], (ch, &[msg]));
    let community = w.community;
    let ban = World::ban_body(&bob);
    let ban = w.sign(
        &owner.key,
        owner.id,
        community,
        &ban,
        &[on],
        &[],
        None,
        None,
    );
    long.state(&mut w, &owner, &[ban.id()], (ch, &[msg]));
    let status: Option<EntryStatus> = {
        w.store.insert(ban.bytes()).unwrap();
        // More than are held for a while without being needed, and none of
        // them needs any room itself.
        for _ in 0..80 {
            long.state(&mut w, &owner, &[ban.id()], (ch, &[msg]));
        }
        let mut on = ban.id();
        for n in 0..80 {
            on = renamed(&mut w, &carol, 1000 + n, on);
            long.state(&mut w, &owner, &[on], (ch, &[msg]));
        }
        w.store.status(&msg)
    };
    assert_eq!(status, Some(EntryStatus::Valid));
    let _: &CommunityStore = &w.store;
}
