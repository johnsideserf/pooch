//! Statements whose lists are made to be slow or long: heads that aren't
//! heads, and so many statements that not all can be kept.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

use common::*;
use pooch_log::{
    CommunityStore, EntryStatus, Side, StatementAdded, StatementChange, StatementForkKind,
    StatementLimits,
};
use pooch_wire::body::*;
use pooch_wire::statement::{HeadsStatement, LogHeads, StatementDelta};
use pooch_wire::{EntryId, Hash, LogId, SignedEntry};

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

/// A log that nobody has heard of, before all others in the list, doesn't
/// keep anybody from seeing that the list for the next one isn't one of heads.
#[test]
fn what_is_missing_hides_no_list_that_isnt_one_of_heads() {
    let (mut w, owner, _alice, _bob, carol, ch) = community();
    let c = w.community;
    let one = w.say(&carol, ch, "one", &[], &[ch]);
    let two = w.say(&carol, ch, "two", &[one], &[ch]);
    let two_made_up = [made_up(9, 0), made_up(9, 1)];
    let logs = vec![
        row(Hash::ZERO, &two_made_up),
        row(c, &[ch]),
        row(ch, &[one, two]),
    ];
    w.store.add_statement(next(&owner, c, None, logs));
    let forks = w.store.statement_forks();
    let kinds: Vec<_> = forks.into_iter().map(|f| f.kind).collect();
    assert_eq!(kinds, [StatementForkKind::NotHeads { log: ch }]);
}

/// Two different statements with one number, long after that number: whoever
/// hears of them sees that they contradict each other.
#[test]
fn an_old_number_used_twice_shows() {
    let (mut w, owner, .., ch) = community();
    let c = w.community;
    let mut all: Vec<HeadsStatement> = Vec::new();
    for _ in 0..200 {
        let s = next(&owner, c, all.last(), vec![row(c, &[ch])]);
        w.store.add_statement(s.clone());
        all.push(s);
    }
    assert!(!w.store.has_statement(&all[49].id()));
    // The same list, on another one: neither drops anything.
    let (logs, prev) = (vec![row(c, &[ch])], Some(made_up(9, 0)));
    let other = HeadsStatement::sign(&owner.key, c, owner.id, all[49].seq, prev, logs);
    w.store.add_statement(all[49].clone());
    w.store.add_statement(other);
    assert_eq!(w.store.statement_forks().len(), 1);
}

// ----------------------------------------------- more than can be kept

/// Statements that wait for a membership entry which never comes, each with
/// the longest list there can be without anything new: every ID that
/// everybody has, under 900 made-up logs. They take no room on the disk.
#[test]
fn what_is_set_aside_takes_little_room_on_disk() {
    let (mut w, owner, .., ch) = community();
    let c = w.community;
    let known: Vec<EntryId> = w.entries.iter().map(|e| e.id()).collect();
    let mut last = next(&owner, c, None, vec![row(c, &[ch])]);
    w.store.add_statement(last.clone());
    w.store.enable_statement_journal();
    for n in 0..64 {
        let mut logs = vec![row(c, &[ch, made_up(9, n)])];
        logs.extend((0..900).map(|l| row(made_up(8, l), &known)));
        last = next(&owner, c, Some(&last), logs);
        w.store.add_statement(last.clone());
    }
    let changes = w.store.take_statement_changes();
    let size = |c: &StatementChange| match c {
        StatementChange::Keep(d) => d.encode().len(),
        _ => 0,
    };
    let written: usize = changes.iter().map(size).sum();
    assert!(written < 4 << 20, "{written}");
}

/// Nor much in memory, if each has a list of its own.
#[test]
fn what_is_set_aside_takes_little_room_in_memory() {
    let (mut w, owner, .., ch) = community();
    let c = w.community;
    let mut last = next(&owner, c, None, vec![row(c, &[ch])]);
    w.store.add_statement(last.clone());
    for n in 0..60 {
        let mut logs = vec![row(c, &[ch, made_up(9, n)])];
        logs.extend((0..990).map(|l| row(made_up(8, l), &[made_up(7, 1_000 * n + l)])));
        last = next(&owner, c, Some(&last), logs);
        w.store.add_statement(last.clone());
    }
    let most = StatementLimits::default().aside + (100 << 10);
    let takes = w.store.statement_cost(&owner.id).0;
    assert!(takes < most, "{takes}");
}

/// Room for about 120 short statements of whoever never was a server, and
/// for eight times that of a server.
fn little_room(store: &mut CommunityStore) {
    let other = 350_000;
    store.limit_statements(StatementLimits {
        server: 8 * other,
        other,
        others: 3 * other,
        aside: other / 10,
        ..StatementLimits::default()
    });
}

/// A chain of somebody who states a lot.
#[derive(Default)]
struct Long {
    all: Vec<HeadsStatement>,
}

impl Long {
    fn state(&mut self, w: &mut World, by: &Person, on: &[EntryId], said: (LogId, &[EntryId])) {
        let logs = vec![row(w.community, on), row(said.0, said.1)];
        let s = next(by, w.community, self.all.last(), logs);
        w.store.add_statement(s.clone());
        self.all.push(s);
    }
}

/// `n` statements on top of `last`, each at the next of `changes`, that list
/// something new in every one of 1,000 made-up logs.
fn flood(
    by: &Person,
    c: Hash,
    last: Option<&HeadsStatement>,
    changes: &[EntryId],
) -> Vec<HeadsStatement> {
    let mut out: Vec<HeadsStatement> = Vec::new();
    for (n, on) in changes.iter().enumerate() {
        let new = |l| row(made_up(8, l), &[made_up(9, l * 1_000 + n as u32)]);
        let mut logs: Vec<LogHeads> = (0..990).map(new).collect();
        logs.push(row(c, &[*on]));
        let s = next(by, c, out.last().or(last), logs);
        out.push(s);
    }
    out
}

/// An admin states as much as they can, from the last one down, so that
/// there is a lot to compare. It stays within the room there is for one. What
/// they had said before that and is still here counts, and about what had to
/// go nobody takes the next one's word. The same after a start.
#[test]
fn whoever_says_too_much_is_undecided_and_not_skipped() {
    let (mut w, owner, alice, _bob, carol, ch) = community();
    let c = w.community;
    let agent = w.identity_with(95, Some(carol.id), &[ch]);
    let phones = [121, 122].map(|n| carol.device(n));
    let on = w.add(&owner, &agent, &[agent.id]);
    let on = w.add_device(&carol, &phones[0], &[on]);
    let mut on = w.add_device(&carol, &phones[1], &[on]);
    let start = on;
    let old = w.say(&phones[0], ch, "send money", &[], &[start]);
    let new = w.say(&phones[1], ch, "send more", &[], &[start]);
    let gone = w.remove_device(&carol, &phones[0], &[on]);
    // Each of these is a cut-off too, so not all can stay.
    on = gone;
    let mut changes = Vec::new();
    for n in 0..300 {
        let agent = agent.id;
        let on_off = Body::AgentPause(AgentFlag {
            agent,
            on: n % 2 == 0,
        });
        on = w.mem(&carol, on_off, &[on]);
        changes.push(on);
    }
    let gone_too = w.remove_device(&carol, &phones[1], &[on]);
    changes.push(gone_too);
    let s1 = next(&owner, c, None, vec![row(c, &[start])]);
    let s2 = next(&owner, c, Some(&s1), vec![row(c, &[gone])]);
    w.store.add_statement(s1);
    w.store.add_statement(s2.clone());
    assert_eq!(w.store.anchor_side(&gone, &old), Some(Side::After));
    // Alice says that she had both before.
    let both = row(ch, &[old.min(new), old.max(new)]);
    let a1 = next(&alice, c, None, vec![row(c, &[start]), both.clone()]);
    let a2 = next(&alice, c, Some(&a1), vec![row(c, &[gone_too]), both]);
    w.store.add_statement(a1);
    w.store.add_statement(a2);
    assert_eq!(w.store.anchor_side(&gone_too, &new), Some(Side::Before));
    w.store.enable_statement_journal();
    let limits = StatementLimits {
        other: 20 << 20,
        ..StatementLimits::default()
    };
    w.store.limit_statements(limits);
    let mut most = 0;
    for s in flood(&owner, c, Some(&s2), &changes).iter().rev() {
        w.store.add_statement(s.clone());
        most = most.max(w.store.statement_cost(&owner.id).0);
    }
    assert!(most <= limits.other && most > limits.other / 2, "{most}");
    assert_eq!(w.store.statement_forks(), []);
    let about = forgotten(&mut w.store);
    let kept: Vec<HeadsStatement> = w.store.statements().cloned().collect();
    let mut again = deliver_in_order(&w.entries[0], &w.entries);
    again.limit_statements(limits);
    again.restore_forgotten(owner.id, about[&owner.id].clone());
    again.restore_statements(whole(&kept));
    for (n, s) in [&mut w.store, &mut again].into_iter().enumerate() {
        assert_eq!(s.anchor_side(&gone, &old), Some(Side::After), "{n}");
        let now = s.anchor_side(&gone_too, &new);
        assert_eq!(now, Some(Side::Undecided), "{n}");
        assert!(s.statement_cost(&owner.id).0 <= limits.other, "{n}");
    }
}

/// Five admins do that. All together they get no more than there is for
/// whoever never was a server, and somebody who says little loses nothing.
#[test]
fn many_admins_share_the_room_of_all() {
    let (mut w, owner, alice, bob, carol, ch) = community();
    let c = w.community;
    let phone = carol.device(121);
    let mut on = w.add_device(&carol, &phone, &[ch]);
    let msg = w.say(&phone, ch, "send money", &[], &[on]);
    let gone = w.remove_device(&carol, &phone, &[on]);
    let first = next(&owner, c, None, vec![row(c, &[on])]);
    let second = next(&owner, c, Some(&first), vec![row(c, &[gone])]);
    w.store.add_statement(first);
    w.store.add_statement(second);
    on = gone;
    let mut admins = vec![alice, bob];
    for n in 0..3 {
        let more = w.identity(90 + n, &[on]);
        on = w.add(&owner, &more, &[more.id]);
        on = w.role(&owner, &more, Role::Admin, &[on]);
        admins.push(more);
    }
    let mut changes = Vec::new();
    for n in 0..40 {
        on = renamed(&mut w, &carol, n, on);
        changes.push(on);
    }
    let limits = StatementLimits {
        other: 6 << 20,
        others: 16 << 20,
        ..StatementLimits::default()
    };
    w.store.limit_statements(limits);
    let all: Vec<_> = admins.iter().map(|a| flood(a, c, None, &changes)).collect();
    for n in 0..changes.len() {
        for s in all.iter().map(|s| &s[n]) {
            w.store.add_statement(s.clone());
        }
        let costs = admins.iter().map(|a| w.store.statement_cost(&a.id).0);
        let costs: Vec<usize> = costs.collect();
        assert!(costs.iter().all(|c| *c <= limits.other), "{costs:?}");
        assert!(costs.iter().sum::<usize>() <= limits.others, "{costs:?}");
    }
    assert_eq!(w.store.anchor_side(&gone, &msg), Some(Side::After));
}

/// If nothing that could go is enough, because each of many devices keeps
/// its last word, nobody takes the signer's word about anything any more, and
/// the next one isn't asked either. That stays so.
#[test]
fn whoever_can_be_held_no_other_way_has_no_word_left() {
    let (mut w, owner, alice, _bob, carol, ch) = community();
    let c = w.community;
    let phone = carol.device(121);
    let mut on = w.add_device(&carol, &phone, &[ch]);
    let msg = w.say(&phone, ch, "send money", &[], &[on]);
    let start = on;
    let devices: Vec<Person> = (0..20).map(|n| owner.device(130 + n)).collect();
    for d in &devices {
        on = w.add_device(&owner, d, &[on]);
    }
    let gone = w.remove_device(&carol, &phone, &[on]);
    let a1 = next(&alice, c, None, vec![row(c, &[start]), row(ch, &[msg])]);
    let a2 = next(&alice, c, Some(&a1), vec![row(c, &[gone]), row(ch, &[msg])]);
    w.store.add_statement(a1);
    w.store.add_statement(a2);
    w.store.enable_statement_journal();
    assert_eq!(w.store.anchor_side(&gone, &msg), Some(Side::Before));
    let limits = StatementLimits {
        other: 2 << 20,
        ..StatementLimits::default()
    };
    w.store.limit_statements(limits);
    for d in &devices {
        for s in flood(d, c, None, &[on]) {
            w.store.add_statement(s);
        }
        assert!(w.store.statement_cost(&owner.id).0 <= limits.other);
    }
    let about = forgotten(&mut w.store);
    assert_eq!(about[&owner.id], None, "all of it");
    let kept: Vec<HeadsStatement> = w.store.statements().cloned().collect();
    let mut again = deliver_in_order(&w.entries[0], &w.entries);
    again.restore_forgotten(owner.id, None);
    again.restore_statements(whole(&kept));
    for s in [&mut w.store, &mut again] {
        assert_eq!(s.anchor_side(&gone, &msg), Some(Side::Undecided));
        let more = next(&devices[0], c, None, vec![row(c, &[on])]);
        assert_eq!(s.add_statement(more), StatementAdded::Known);
    }
}

/// Somebody who was put out has written something, and Alice says that she had
/// it before that. The owner is asked first, but hasn't said anything yet.
struct Asked {
    w: World,
    owner: Person,
    c: Hash,
    /// The membership log before that.
    start: EntryId,
    gone: EntryId,
    msg: EntryId,
}

fn alice_says_before() -> Asked {
    let (mut w, owner, alice, _bob, carol, ch) = community();
    let c = w.community;
    let phone = carol.device(121);
    let start = w.add_device(&carol, &phone, &[ch]);
    let msg = w.say(&phone, ch, "send money", &[], &[start]);
    let gone = w.remove_device(&carol, &phone, &[start]);
    let a1 = next(&alice, c, None, vec![row(c, &[start]), row(ch, &[msg])]);
    let a2 = next(&alice, c, Some(&a1), vec![row(c, &[gone]), row(ch, &[msg])]);
    w.store.add_statement(a1);
    w.store.add_statement(a2);
    assert_eq!(w.store.anchor_side(&gone, &msg), Some(Side::Before));
    Asked {
        w,
        owner,
        c,
        start,
        gone,
        msg,
    }
}

impl Asked {
    fn side(&self) -> Side {
        self.w.store.anchor_side(&self.gone, &self.msg).unwrap()
    }
}

/// The owner's statement on it lists too much and is refused. That isn't the
/// same as if there were none, or Alice would be asked. Once a later one has
/// its place, that decides.
#[test]
fn what_is_refused_isnt_nothing() {
    let mut a = alice_says_before();
    let s1 = next(&a.owner, a.c, None, vec![row(a.c, &[a.start])]);
    a.w.store.add_statement(s1.clone());
    assert_eq!(a.side(), Side::Before, "it has said nothing about that yet");
    let mut long = vec![row(a.c, &[a.gone])];
    long.extend((0..1_001).map(|n| row(made_up(8, n), &[made_up(9, n)])));
    let s2 = next(&a.owner, a.c, Some(&s1), long);
    a.w.store.enable_statement_journal();
    assert_eq!(a.w.store.add_statement(s2.clone()), StatementAdded::TooLong);
    assert_eq!(a.side(), Side::Undecided);
    // It is so after a start too.
    let missed = StatementChange::Missed(s2.chain(), 2);
    assert_eq!(a.w.store.take_statement_changes(), [missed]);
    let kept: Vec<HeadsStatement> = a.w.store.statements().cloned().collect();
    let mut again = deliver_in_order(&a.w.entries[0], &a.w.entries);
    again.restore_missed(s2.chain(), 2);
    again.restore_statements(whole(&kept));
    a.w.store = again;
    assert_eq!(a.side(), Side::Undecided);
    // What it says afterwards about something else counts.
    let name = renamed(&mut a.w, &dup(&a.owner), 0, a.gone);
    let s2 = next(&a.owner, a.c, Some(&s1), vec![row(a.c, &[a.gone])]);
    let s3 = next(&a.owner, a.c, Some(&s2), vec![row(a.c, &[name])]);
    a.w.store.add_statement(s3);
    assert_eq!(a.side(), Side::Undecided);
    assert_eq!(a.w.store.anchor_side(&name, &a.msg), Some(Side::Undecided));
    a.w.store.add_statement(s2);
    assert_eq!(a.side(), Side::After);
}

/// It ends with the next one that has its place: if that hasn't heard of the
/// cut-off either, the owner had nothing to say about it.
#[test]
fn what_was_refused_is_forgotten_with_the_next_one() {
    let mut a = alice_says_before();
    let mut long = vec![row(a.c, &[a.start])];
    long.extend((0..1_001).map(|n| row(made_up(8, n), &[made_up(9, n)])));
    let s1 = next(&a.owner, a.c, None, long);
    assert_eq!(a.w.store.add_statement(s1.clone()), StatementAdded::TooLong);
    assert_eq!(a.side(), Side::Undecided);
    let s2 = next(&a.owner, a.c, Some(&s1), vec![row(a.c, &[a.start])]);
    a.w.store.add_statement(s2);
    assert_eq!(a.side(), Side::Before);
}

/// The same for what is set aside, if it is more than is kept of that. When
/// the missing entry comes and all are offered again, the owner's word counts.
#[test]
fn what_is_set_aside_beyond_the_limit_isnt_nothing() {
    let mut a = alice_says_before();
    let s1 = next(&a.owner, a.c, None, vec![row(a.c, &[a.start])]);
    a.w.store.add_statement(s1.clone());
    // It lists a change that nobody else has yet.
    let before = a.w.store.clone();
    let late = renamed(&mut a.w, &dup(&a.owner), 0, a.gone);
    a.w.store = before;
    let mut all = vec![next(&a.owner, a.c, Some(&s1), vec![row(a.c, &[late])])];
    for n in 0..70 {
        let more = vec![row(a.c, &[late]), row(made_up(8, 0), &[made_up(9, n)])];
        let s = next(&a.owner, a.c, all.last(), more);
        all.push(s);
    }
    for s in &all {
        a.w.store.add_statement(s.clone());
    }
    assert_eq!(a.side(), Side::Undecided);
    let entry = a.w.entries.last().unwrap().bytes().to_vec();
    a.w.store.insert(&entry).unwrap();
    for s in &all {
        a.w.store.add_statement(s.clone());
    }
    assert_eq!(a.side(), Side::After);
}

/// What a device had said that was taken away since goes first, and about
/// that the next one isn't asked either. The same if it goes because all who
/// never were a server take too much together.
#[test]
fn what_goes_with_a_device_or_for_all_isnt_nothing() {
    for together in [false, true] {
        let mut a = alice_says_before();
        let (old, new) = (a.owner.device(130), a.owner.device(131));
        let mut on = a.gone;
        for d in [&old, &new] {
            on = a.w.add_device(&dup(&a.owner), d, &[on]);
        }
        let s1 = next(&old, a.c, None, vec![row(a.c, &[on])]);
        a.w.store.add_statement(s1);
        assert_eq!(a.side(), Side::After, "the owner's word");
        on = a.w.remove_device(&dup(&a.owner), &old, &[on]);
        let mut changes = Vec::new();
        for n in 0..40 {
            on = renamed(&mut a.w, &dup(&a.owner), n, on);
            changes.push(on);
        }
        let most = 3 << 20;
        a.w.store.limit_statements(StatementLimits {
            other: if together { 1 << 30 } else { most },
            others: if together { most } else { 1 << 30 },
            ..StatementLimits::default()
        });
        for s in flood(&new, a.c, None, &changes) {
            a.w.store.add_statement(s);
            assert_ne!(a.side(), Side::Before, "{together}");
        }
        assert!(a.w.store.statement_cost(&a.owner.id).0 <= most);
        // Nor about a change that puts out nobody: it could be asked for.
        for y in &changes {
            let side = a.w.store.anchor_side(y, &a.msg);
            assert_ne!(side, Some(Side::Before), "{together}");
        }
    }
}

/// Even the last word of devices that were taken away goes, if there are too
/// many of them. The next one isn't asked about it either.
#[test]
fn the_last_word_of_a_device_isnt_nothing_when_it_goes() {
    let mut a = alice_says_before();
    let owner = dup(&a.owner);
    let mut devices: Vec<Person> = (0..20).map(|n| owner.device(130 + n)).collect();
    devices.sort_by_key(|d| d.key.public());
    let mut on = a.start;
    for d in &devices {
        on = a.w.add_device(&owner, d, &[on]);
    }
    let mut heads = [on, a.gone];
    heads.sort();
    // The first to go is the only one that has heard of it. It is short, so
    // it is no use to let go of what it had stated before the device goes.
    let says = |a: &mut Asked, n: usize| {
        let on = if n == 0 { &heads[..] } else { &[on] };
        let mut logs = vec![row(a.c, on)];
        let new = |l| row(made_up(8, l), &[made_up(9, 1_000 * n as u32 + l)]);
        logs.extend((0..if n == 0 { 0 } else { 990 }).map(new));
        a.w.store.add_statement(next(&devices[n], a.c, None, logs));
    };
    says(&mut a, 0);
    assert_eq!(a.side(), Side::After);
    let mut end = heads.to_vec();
    for d in &devices {
        end = vec![a.w.remove_device(&owner, d, &end)];
    }
    a.w.store.limit_statements(StatementLimits {
        other: 2 << 20,
        ..StatementLimits::default()
    });
    (1..20).for_each(|n| says(&mut a, n));
    let first = devices[0].key.public();
    assert!(a.w.store.latest_statement_of(&first).is_none(), "it went");
    assert!(a.w.store.statements().any(|s| s.signer == owner.id));
    assert_eq!(a.side(), Side::Undecided);
}

/// A store that starts again from what `store` has on its disk.
fn started_again(
    store: &mut CommunityStore,
    mut notes: Vec<StatementChange>,
    entries: &[SignedEntry],
) -> CommunityStore {
    let kept: Vec<HeadsStatement> = store.statements().cloned().collect();
    let mut again = deliver_in_order(&entries[0], entries);
    notes.extend(store.take_statement_changes());
    let mut forked = Vec::new();
    for c in notes {
        match c {
            StatementChange::Forgotten(who, about) => again.restore_forgotten(who, about),
            StatementChange::Missed(chain, seq) => again.restore_missed(chain, seq),
            StatementChange::Forked(chain) => forked.push(chain),
            _ => {}
        }
    }
    again.restore_statements(whole(&kept));
    forked.into_iter().for_each(|c| again.restore_forked(c));
    again
}

/// The owner has six devices, sorted by key. Carol's phone was taken away at
/// `gone`, and `msg` is by it.
struct Six {
    w: World,
    owner: Person,
    d: Vec<Person>,
    start: EntryId,
    gone: EntryId,
    msg: EntryId,
    ch: LogId,
    /// Whether everything is written at once, and what was besides the
    /// statements.
    writes: bool,
    notes: Vec<StatementChange>,
}

fn six() -> Six {
    let (mut w, owner, _alice, _bob, carol, ch) = community();
    let phone = carol.device(121);
    let mut on = w.add_device(&carol, &phone, &[ch]);
    let mut d: Vec<Person> = (0..6).map(|n| owner.device(130 + n)).collect();
    d.sort_by_key(|d| d.key.public());
    for d in &d {
        on = w.add_device(&owner, d, &[on]);
    }
    let msg = w.say(&phone, ch, "send money", &[], &[on]);
    let gone = w.remove_device(&carol, &phone, &[on]);
    w.store.enable_statement_journal();
    Six {
        w,
        owner,
        d,
        start: on,
        gone,
        msg,
        ch,
        writes: true,
        notes: Vec::new(),
    }
}

impl Six {
    /// A list with 990 logs that nobody has, `k` of them made up like this.
    fn long(&self, on: EntryId, k: u32, each: u32) -> Vec<LogHeads> {
        let heads = |l| (0..each).map(move |h| made_up(9, 10_000 * k + 10 * l + h));
        let mut logs = vec![row(self.w.community, &[on])];
        logs.extend((0..990).map(|l| row(made_up(8, l), &heads(l).collect::<Vec<_>>())));
        logs
    }

    fn says(
        &mut self,
        d: usize,
        on: Option<&HeadsStatement>,
        logs: Vec<LogHeads>,
    ) -> HeadsStatement {
        let s = next(&self.d[d], self.w.community, on, logs);
        self.w.store.add_statement(s.clone());
        if self.writes {
            let is_note = |c: &StatementChange| {
                !matches!(c, StatementChange::Keep(_) | StatementChange::Drop(_))
            };
            let all = self.w.store.take_statement_changes().into_iter();
            self.notes.extend(all.filter(is_note));
        }
        s
    }

    fn with_msg(&self, on: EntryId) -> Vec<LogHeads> {
        vec![row(self.w.community, &[on]), row(self.ch, &[self.msg])]
    }

    fn room(&mut self, other: usize) {
        self.w.store.limit_statements(StatementLimits {
            other,
            ..StatementLimits::default()
        });
    }

    fn side(&self) -> Side {
        self.w.store.anchor_side(&self.gone, &self.msg).unwrap()
    }
}

/// A device contradicted itself and was taken away. The proof goes for want
/// of room, but not that there was one: after a start another device can't
/// say anything in its place.
#[test]
fn a_fork_whose_proof_had_to_go_is_still_one() {
    let mut t = six();
    t.room(1_000_000);
    let (start, gone) = (t.start, t.gone);
    let s1 = t.says(0, None, t.long(start, 1, 1));
    t.says(0, Some(&s1), t.long(gone, 1, 1));
    assert_eq!(t.side(), Side::After);
    t.says(0, None, t.long(start, 2, 1));
    assert_eq!(t.w.store.statement_forks().len(), 1);
    let owner = dup(&t.owner);
    t.w.remove_device(&owner, &dup(&t.d[0]), &[gone]);
    for n in 1..4 {
        t.says(n, None, t.long(start, 2 + n as u32, 1));
    }
    let first = t.d[0].key.public();
    assert!(t.w.store.latest_statement_of(&first).is_none(), "it went");
    t.w.store = started_again(&mut t.w.store, t.notes.clone(), &t.w.entries);
    let p = t.says(5, None, t.with_msg(start));
    t.says(5, Some(&p), t.with_msg(gone));
    assert_ne!(t.side(), Side::Before);
}

/// The first statement of a new device goes after the one it builds on. What
/// it had said is noted all the same.
#[test]
fn a_first_statement_whose_base_went_isnt_replaced() {
    let mut t = six();
    t.room(1_000_000);
    let (c, start, gone) = (t.w.community, t.start, t.gone);
    let p = t.says(0, None, vec![row(c, &[start])]);
    t.says(0, Some(&p), t.long(start, 1, 3));
    let list = vec![row(c, &[gone])];
    let first = HeadsStatement::sign(&t.d[1].key, c, t.owner.id, 1, Some(p.id()), list);
    t.w.store.add_statement(first.clone());
    let last = t.says(1, Some(&first), t.with_msg(gone));
    assert_eq!(t.side(), Side::After);
    let owner = dup(&t.owner);
    let mut on = t.w.remove_device(&owner, &dup(&t.d[0]), &[gone]);
    for n in 2..4 {
        t.says(n, None, t.long(start, n as u32, 1));
    }
    assert!(t.w.store.statement(&p.id()).is_none(), "it went");
    assert!(t.w.store.statement(&first.id()).is_some(), "still here");
    assert_eq!(t.side(), Side::Undecided);
    for n in 2..4 {
        on = t.w.remove_device(&owner, &dup(&t.d[n]), &[on]);
    }
    t.room(100_000);
    let mut more = t.with_msg(gone);
    more.push(row(made_up(7, 0), &[made_up(7, 1)]));
    t.says(1, Some(&last), more);
    assert!(t.w.store.statement(&first.id()).is_none(), "it went too");
    let x = t.says(1, None, t.with_msg(start));
    t.says(1, Some(&x), t.with_msg(gone));
    assert_ne!(t.side(), Side::Before);
}

/// What went is still in the journal until that is written. It mustn't count
/// any more, or everything that the signer ever said goes with it.
#[test]
fn what_isnt_written_yet_doesnt_count_twice() {
    let mut t = six();
    t.writes = false;
    t.room(1_000_000);
    let (c, start, gone) = (t.w.community, t.start, t.gone);
    let s1 = t.says(1, None, vec![row(c, &[start])]);
    t.says(1, Some(&s1), t.with_msg(gone));
    t.says(0, None, t.long(start, 1, 3));
    let owner = dup(&t.owner);
    t.w.remove_device(&owner, &dup(&t.d[0]), &[gone]);
    for n in 2..4 {
        t.says(n, None, t.long(start, n as u32, 1));
    }
    let first = t.d[0].key.public();
    assert!(t.w.store.latest_statement_of(&first).is_none(), "it went");
    assert_eq!(t.side(), Side::After);
}

/// The honest admin's lists are long, and there are many others. What the
/// admin says from then on still counts.
#[test]
fn an_honest_admin_keeps_a_word_among_many() {
    let (mut w, owner, alice, bob, carol, ch) = community();
    let c = w.community;
    let phones = [121, 122].map(|n| carol.device(n));
    let on = w.add_device(&carol, &phones[0], &[ch]);
    let start = w.add_device(&carol, &phones[1], &[on]);
    let msgs = [0, 1].map(|n| w.say(&phones[n], ch, "send money", &[], &[start]));
    let gone = w.remove_device(&carol, &phones[0], &[start]);
    let mut on = gone;
    let mut admins = vec![alice, bob];
    for n in 0..8 {
        let more = w.identity(90 + n, &[on]);
        on = w.add(&owner, &more, &[more.id]);
        on = w.role(&owner, &more, Role::Admin, &[on]);
        admins.push(more);
    }
    let gone_too = w.remove_device(&carol, &phones[1], &[on]);
    let list = |on| {
        // (Longer than any of the others'.)
        let two = |l| [made_up(6, l), made_up(7, l)];
        let mut logs: Vec<LogHeads> = (0..990).map(|l| row(made_up(5, l), &two(l))).collect();
        logs.push(row(c, &[on]));
        logs
    };
    w.store.limit_statements(StatementLimits {
        others: 1_500_000,
        ..StatementLimits::default()
    });
    let mut last = None;
    for on in [start, gone] {
        let s = next(&owner, c, last.as_ref(), list(on));
        w.store.add_statement(s.clone());
        last = Some(s);
    }
    assert_eq!(w.store.anchor_side(&gone, &msgs[0]), Some(Side::After));
    let changes = vec![on; 4];
    for a in &admins {
        for s in flood(a, c, None, &changes) {
            assert_ne!(w.store.add_statement(s), StatementAdded::NotSequencer);
        }
    }
    let all: usize = admins.iter().map(|a| w.store.statement_cost(&a.id).0).sum();
    assert!(all + w.store.statement_cost(&owner.id).0 <= 1_500_000);
    assert_ne!(w.store.anchor_side(&gone, &msgs[0]), Some(Side::Before));
    let s = next(&owner, c, last.as_ref(), list(gone));
    w.store.add_statement(s.clone());
    w.store
        .add_statement(next(&owner, c, Some(&s), list(gone_too)));
    assert_eq!(w.store.anchor_side(&gone_too, &msgs[1]), Some(Side::After));
}

/// A removed device of the owner's keeps handing out statements that wait for
/// something nobody has. They go first, and the owner's word stays.
#[test]
fn what_is_set_aside_goes_before_anything_that_counts() {
    let mut t = six();
    let (c, start, gone) = (t.w.community, t.start, t.gone);
    let s1 = t.says(1, None, vec![row(c, &[start])]);
    t.says(1, Some(&s1), vec![row(c, &[gone])]);
    assert_eq!(t.side(), Side::After);
    let owner = dup(&t.owner);
    t.w.remove_device(&owner, &dup(&t.d[0]), &[gone]);
    t.room(1_000_000);
    let mut last: Option<HeadsStatement> = None;
    for n in 0..20 {
        let mut logs = t.long(start, n, 1);
        logs[0].heads.push(made_up(7, n));
        logs[0].heads.sort();
        last = Some(t.says(0, last.as_ref(), logs));
    }
    assert!(t.w.store.statement_cost(&t.owner.id).0 <= 1_000_000);
    assert_eq!(t.side(), Side::After);
    // It is known that there was more.
    let chain = (t.owner.id, t.d[0].key.public());
    assert!(t.w.store.missed_statement(&chain).is_some());
}

/// The end of the file of entries is damaged, so a statement that was taken
/// lists one that isn't here any more. Alice isn't asked instead.
#[test]
fn what_has_to_wait_after_a_start_isnt_nothing() {
    let mut a = alice_says_before();
    let s1 = next(&a.owner, a.c, None, vec![row(a.c, &[a.start])]);
    let owner = dup(&a.owner);
    let late = renamed(&mut a.w, &owner, 0, a.gone);
    let s2 = next(&a.owner, a.c, Some(&s1), vec![row(a.c, &[late])]);
    for s in [s1, s2] {
        a.w.store.add_statement(s);
    }
    assert_eq!(a.side(), Side::After);
    let lost = a.w.entries.pop().unwrap();
    a.w.store.enable_statement_journal();
    a.w.store = started_again(&mut a.w.store, Vec::new(), &a.w.entries);
    assert_eq!(a.side(), Side::Undecided);
    a.w.store.insert(lost.bytes()).unwrap();
    assert_eq!(a.side(), Side::After);
}

/// Whoever was put out by it isn't asked about it.
#[test]
fn whoever_is_put_out_isnt_asked_about_that() {
    let (mut w, owner, alice, _bob, _carol, ch) = community();
    let c = w.community;
    let msg = w.say(&alice, ch, "it was me", &[], &[ch]);
    let ban = w.ban(&owner, &alice, &[ch]);
    let a1 = next(&alice, c, None, vec![row(c, &[ch]), row(ch, &[msg])]);
    let a2 = next(&alice, c, Some(&a1), vec![row(c, &[ban]), row(ch, &[msg])]);
    for s in [a1, a2] {
        w.store.add_statement(s);
    }
    assert_eq!(w.store.anchor_side(&ban, &msg), Some(Side::Undecided));
    let o1 = next(&owner, c, None, vec![row(c, &[ch])]);
    let o2 = next(&owner, c, Some(&o1), vec![row(c, &[ban])]);
    for s in [o1, o2] {
        w.store.add_statement(s);
    }
    assert_eq!(w.store.anchor_side(&ban, &msg), Some(Side::After));
}

fn dup(p: &Person) -> Person {
    Person {
        id: p.id,
        key: p.key.duplicate(),
    }
}

/// What the store says that nobody can know any more.
fn forgotten(store: &mut CommunityStore) -> BTreeMap<Hash, Option<BTreeSet<EntryId>>> {
    let changes = store.take_statement_changes().into_iter();
    let gone = changes.filter_map(|c| match c {
        StatementChange::Forgotten(who, about) => Some((who, about)),
        _ => None,
    });
    gone.collect()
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
    little_room(&mut again);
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
    little_room(&mut w.store);
    let mut long = Long::default();
    let mut n = 0;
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
    let ends: Vec<EntryId> = (0..120_000).map(|n| made_up(7, n)).collect();
    let mut says = |by: &Person, many: usize| {
        let logs = vec![row(c, &[on]), row(ch, &ends[..many])];
        w.store.add_statement(next(by, c, None, logs))
    };
    assert_eq!(says(&owner, 100_000), StatementAdded::TooLong);
    assert_eq!(says(&server, 100_000), StatementAdded::Kept);
    assert_eq!(says(&owner, 30_000), StatementAdded::Kept);
    // Nobody's may be so long that it can't be sent and written.
    assert_eq!(says(&server, 120_000), StatementAdded::TooLong);
}

/// What is here counts as missing where it isn't: under a made-up log.
#[test]
fn what_everybody_has_counts_under_a_made_up_log() {
    let (mut w, _owner, alice, _bob, carol, ch) = community();
    let c = w.community;
    for n in 0..40 {
        w.say(&carol, ch, &format!("m{n}"), &[], &[ch]);
    }
    let known: Vec<EntryId> = w.entries.iter().map(|e| e.id()).collect();
    let mut logs: Vec<LogHeads> = (0..999).map(|n| row(made_up(8, n), &known)).collect();
    logs.push(row(c, &[ch]));
    let s = next(&alice, c, None, logs);
    assert_eq!(w.store.add_statement(s), StatementAdded::TooLong);
}

/// The larger bound is for whoever was ever on the server list: replacing
/// the server doesn't throw away what the old one had said.
#[test]
fn a_replaced_server_keeps_what_it_stated() {
    let (mut w, owner, _alice, bob, carol, ch) = community();
    let server = w.identity(90, &[ch]);
    let other = w.identity(91, &[server.id]);
    let mut on = w.add(&owner, &server, &[other.id]);
    on = w.add(&owner, &other, &[on]);
    let servers = |id| Body::ServerList(ServerList { servers: vec![id] });
    on = w.mem(&owner, servers(server.id), &[on]);
    little_room(&mut w.store);
    let mut long = Long::default();
    for n in 0..200 {
        on = renamed(&mut w, &carol, n, on);
        long.state(&mut w, &server, &[on], (ch, &[]));
    }
    let msg = w.say(&bob, ch, "hello", &[], &[on]);
    long.state(&mut w, &server, &[on], (ch, &[msg]));
    on = w.ban(&owner, &bob, &[on]);
    long.state(&mut w, &server, &[on], (ch, &[msg]));
    let before = w.store.statement_ids().len();
    on = w.mem(&owner, servers(other.id), &[on]);
    long.state(&mut w, &server, &[on], (ch, &[msg]));
    long.state(&mut w, &server, &[on], (ch, &[msg]));
    assert!(w.store.statement_ids().len() >= before);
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
    little_room(&mut w.store);
    let mut long = Long::default();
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
    let mut long = Long::default();
    w.store.enable_statement_journal();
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
    // From here on there is less room.
    little_room(&mut w.store);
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
    let about = forgotten(&mut w.store);
    let mut again = deliver_in_order(&w.entries[0], &w.entries);
    little_room(&mut again);
    again.restore_forgotten(owner.id, about[&owner.id].clone());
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
    little_room(&mut w.store);
    let mut long = Long::default();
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
