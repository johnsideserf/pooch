//! What a server can and can't change afterwards about what it stated: with
//! a free number, with another device, with a line that it left unfinished.
//! And what an honest one that goes on as a new device keeps.
//!
//! The attacks are all the same story. Carol's phone was stolen and
//! removed. Whoever has it writes something that names only what was there
//! before, and the server, which works together with them, wants everybody
//! to believe that it had this before the removal.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::*;
use pooch_log::{EntryStatus, Letter, Side, Standing, StatementAdded};
use pooch_wire::body::*;
use pooch_wire::statement::{HeadsStatement, LogHeads};
use pooch_wire::{EntryId, Hash};
use proptest::prelude::*;

/// The root of a tree with the thief's letter in it.
const ROOT: Hash = Hash([0x55; 32]);

struct Theft {
    w: World,
    ch: EntryId,
    owner: Person,
    server: Person,
    /// Other devices of the server, not added yet: one whose key sorts
    /// below its first one, and one above.
    others: [Person; 2],
    carol: Person,
    phone: Person,
    /// The head before the phone was removed, and its removal.
    before: EntryId,
    removed: EntryId,
    /// The thief's message.
    msg: EntryId,
}

fn dup(p: &Person) -> Person {
    Person {
        key: p.key.duplicate(),
        id: p.id,
    }
}

fn theft() -> Theft {
    let (mut w, owner, _alice, _bob, carol, ch) = community();
    let server = w.identity(90, &[ch]);
    let joined = w.add(&owner, &server, &[server.id]);
    let servers = vec![server.id];
    let listed = w.mem(&owner, Body::ServerList(ServerList { servers }), &[joined]);
    let phone = carol.device(31);
    let before = w.add_device(&carol, &phone, &[listed]);
    let removed = w.remove_device(&carol, &phone, &[before]);
    let msg = w.say(&phone, ch, "send money", &[], &[before]);
    let mine = server.key.public();
    let below = (100..200).map(|n| server.device(n));
    let below = below.into_iter().find(|p| p.key.public() < mine).unwrap();
    let above = (100..200).map(|n| server.device(n));
    let above = above.into_iter().find(|p| p.key.public() > mine).unwrap();
    Theft {
        w,
        ch,
        owner,
        server,
        others: [below, above],
        carol,
        phone,
        before,
        removed,
        msg,
    }
}

/// What a statement lists: heads of the membership log, and whether the
/// thief's message is in it.
type Lists<'a> = (&'a [EntryId], bool);

impl Theft {
    fn sign(
        &self,
        by: &Person,
        seq: u64,
        prev: Option<&HeadsStatement>,
        (heads, with_msg): Lists<'_>,
        mail: Hash,
    ) -> HeadsStatement {
        let c = self.w.community;
        let mut logs = vec![LogHeads {
            log: c,
            heads: heads.to_vec(),
        }];
        if with_msg {
            logs.push(LogHeads {
                log: self.ch,
                heads: vec![self.msg],
            });
        }
        let prev = prev.map(HeadsStatement::id);
        HeadsStatement::sign_with_mail(&by.key, c, by.id, (seq, prev, prev), mail, logs)
    }

    /// Signs a statement and gives it to everybody.
    fn states(
        &mut self,
        by: &Person,
        seq: u64,
        prev: Option<&HeadsStatement>,
        lists: Lists<'_>,
        mail: Hash,
    ) -> HeadsStatement {
        let s = self.sign(by, seq, prev, lists, mail);
        self.w.store.add_statement(s.clone());
        s
    }

    /// The server adds `new` to its devices, on top of `on`.
    fn adds(&mut self, new: &Person, on: EntryId) -> EntryId {
        let server = dup(&self.server);
        self.w.add_device(&server, new, &[on])
    }

    /// Where the thief's letter stands.
    fn letter(&self) -> Standing {
        self.w.store.letter_standing(&Letter {
            author: &self.carol.id,
            device: &self.phone.key.public(),
            heads: &[self.before],
            had: &[self.removed],
            root: Some(&ROOT),
        })
    }

    fn side(&self) -> Side {
        self.w.store.anchor_side(&self.removed, &self.msg).unwrap()
    }

    fn forks(&self) -> usize {
        self.w.store.statement_forks().len()
    }

    /// Neither the letter nor the message is believed.
    fn nobody_is_fooled(&self, when: &str) {
        assert_ne!(self.letter(), Standing::Counts, "{when}");
        assert_ne!(self.side(), Side::Before, "{when}");
        assert_ne!(self.w.status(&self.msg), EntryStatus::Valid, "{when}");
    }
}

fn other(n: u8) -> Hash {
    Hash([n; 32])
}

/// One statement of a server that signs whatever helps.
#[derive(Clone, Debug)]
struct Any {
    /// Which of its three devices.
    by: usize,
    /// With the number and the `prev` that belong there, not these.
    next: bool,
    seq: u64,
    /// One of those signed so far, or none.
    prev: Option<prop::sample::Index>,
    /// Which heads of the membership log, and whether the message.
    heads: usize,
    with_msg: bool,
    /// With the thief's letter in the tree.
    root: bool,
    /// Its `step`: as `prev`.
    step: Option<prop::sample::Index>,
}

fn any_statement() -> impl Strategy<Value = Any> {
    let prev = || prop::option::weighted(0.8, any::<prop::sample::Index>());
    let what = (0..4usize, any::<bool>(), prop::bool::weighted(0.3));
    let next = prop::bool::weighted(0.6);
    (0..3usize, 1..5u64, prev(), what, prev(), next).prop_map(
        |(by, seq, prev, (heads, with_msg, root), step, next)| Any {
            by,
            next,
            seq,
            prev,
            heads,
            with_msg,
            root,
            step,
        },
    )
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: std::env::var("PROPTEST_CASES")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(400),
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    /// Whatever it signs with whatever number, on whatever and in whatever
    /// order: if somebody has its word on the removal, nothing that is
    /// written after that ever counts as from before. (What was there by
    /// then, and is listed together with the removal, is a tie. That it can
    /// decide later: it could have done so at the time.) And whoever has
    /// the same statements believes the same.
    #[test]
    fn what_is_written_after_its_word_never_counts(
        plan in prop::collection::vec(any_statement(), 1..14),
        written in 0..8usize,
        sort in prop::collection::vec(any::<u32>(), 14),
        reserve in any::<bool>(),
    ) {
        let mut t = theft();
        let on = if reserve { t.before } else { t.removed };
        let others = [dup(&t.others[0]), dup(&t.others[1])];
        let low = t.adds(&others[0], on);
        let high = t.adds(&others[1], low);
        let devices = [dup(&t.server), dup(&others[0]), dup(&others[1])];
        let heads: [&[EntryId]; 4] = if reserve {
            [&[t.before], &[t.removed], &[high], &[t.removed, high]]
        } else {
            [&[t.before], &[t.removed], &[low], &[high]]
        };
        let heads = heads.map(<[EntryId]>::to_vec);
        let mut signed: Vec<HeadsStatement> = Vec::new();
        for (n, a) in plan.iter().enumerate() {
            let there = n >= written;
            let mine = signed.iter().rev().find(|s| s.device == devices[a.by].key.public());
            let of = |i: &Option<prop::sample::Index>| {
                let i = i.as_ref().filter(|_| !signed.is_empty())?;
                Some(signed[i.index(signed.len())].id())
            };
            // Mostly the next one of its device, as an honest one would be.
            let (seq, prev) = match mine {
                Some(s) if a.next => (s.seq + 1, Some(s.id())),
                None if a.next => (1, of(&a.prev)),
                _ => (a.seq, of(&a.prev)),
            };
            let c = t.w.community;
            let mut logs = vec![LogHeads { log: c, heads: heads[a.heads].clone() }];
            if a.with_msg && there {
                logs.push(LogHeads { log: t.ch, heads: vec![t.msg] });
            }
            let mail = if a.root && there { ROOT } else { other(1) };
            let (by, at) = (&devices[a.by], (seq, prev, of(&a.step)));
            signed.push(HeadsStatement::sign_with_mail(&by.key, c, by.id, at, mail, logs));
        }
        let empty = t.w.store.clone();
        let (mut side, mut letter) = (false, false);
        for (n, s) in signed.iter().enumerate() {
            if n == written {
                side = t.side() == Side::After;
                letter = t.letter() == Standing::Refused;
            }
            t.w.store.add_statement(s.clone());
            prop_assert!(!(side && t.side() == Side::Before), "side, at {n}");
            prop_assert!(!(letter && t.letter() == Standing::Counts), "letter, at {n}");
        }
        let one = (t.side(), t.letter());
        t.w.store = empty;
        let mut order: Vec<_> = signed.iter().zip(&sort).collect();
        order.sort_by_key(|(_, n)| **n);
        for (s, _) in order {
            t.w.store.add_statement(s.clone());
        }
        prop_assert_eq!((t.side(), t.letter()), one);
    }
}

/// It leaves numbers free and uses one later, with the same heads as the
/// statement that covered the removal.
#[test]
fn a_free_number_is_no_use() {
    for start_again in [false, true] {
        let mut t = theft();
        let server = dup(&t.server);
        let (first, gone) = ([t.before], [t.removed]);
        let s1 = t.states(&server, 1, None, (&first, false), other(1));
        t.states(&server, 9, Some(&s1), (&gone, false), other(9));
        t.nobody_is_fooled("before");
        let prev = (!start_again).then_some(&s1);
        t.states(&server, 5, prev, (&gone, false), ROOT);
        t.nobody_is_fooled("after");
        // Nor with one from before the removal in front of it.
        let s4 = t.states(&server, 4, prev, (&first, true), other(4));
        t.states(&server, 5, Some(&s4), (&gone, true), ROOT);
        t.nobody_is_fooled("with two");
    }
}

/// With every number used once, whatever is slipped in is the second with
/// its number, or takes back what a later one listed.
#[test]
fn whatever_is_slipped_in_shows() {
    for (seq, on) in [(1, None), (2, Some(1)), (2, None), (0, None), (3, Some(1))] {
        let mut t = theft();
        let server = dup(&t.server);
        let (first, gone) = ([t.before], [t.removed]);
        let s1 = t.states(&server, 1, None, (&first, false), other(1));
        let s2 = t.states(&server, 2, Some(&s1), (&gone, false), other(2));
        t.states(&server, 3, Some(&s2), (&gone, false), other(3));
        assert_eq!(t.letter(), Standing::Refused);
        assert_eq!(t.side(), Side::After);
        t.states(&server, seq, on.map(|_| &s1), (&gone, true), ROOT);
        t.nobody_is_fooled(&format!("{seq}"));
        // What can't be a statement at all isn't one, and proves nothing.
        let nonsense = seq == 0 || (seq > 1 && on.is_none());
        assert_eq!(t.forks(), usize::from(!nonsense), "{seq}");
    }
}

/// A number that doesn't follow the one before is never what decides, and
/// neither is a first statement on top of one of its own.
#[test]
fn a_statement_that_doesnt_follow_decides_nothing() {
    let mut t = theft();
    let server = dup(&t.server);
    let (first, gone) = ([t.before], [t.removed]);
    let s1 = t.states(&server, 1, None, (&first, true), ROOT);
    t.states(&server, 3, Some(&s1), (&gone, true), other(3));
    t.nobody_is_fooled("3 after 1");
    let bad = t.sign(&server, 2, None, (&gone, true), ROOT);
    assert_eq!(t.w.store.add_statement(bad), StatementAdded::Bad);
    let bad = t.sign(&server, 0, None, (&gone, true), ROOT);
    assert_eq!(t.w.store.add_statement(bad), StatementAdded::Bad);
}

/// Its new device says that it had the message, or the letter, before the
/// removal. Its first one has said otherwise.
#[test]
fn a_new_device_cant_overrule_the_first_one() {
    for n in 0..2 {
        for knows in [None, Some(1), Some(2)] {
            let mut t = theft();
            let (server, new) = (dup(&t.server), dup(&t.others[n]));
            let (first, gone) = ([t.before], [t.removed]);
            let s1 = t.states(&server, 1, None, (&first, false), other(1));
            let s2 = t.states(&server, 2, Some(&s1), (&gone, false), other(2));
            let added = t.adds(&new, t.removed);
            let on = knows.map(|n| if n == 1 { &s1 } else { &s2 });
            // At once, or with one before the removal in front of it.
            let mut u = t.w.store.clone();
            t.states(&new, 1, on, (&[added], true), ROOT);
            t.nobody_is_fooled(&format!("device {n}, on {knows:?}"));
            assert_eq!(t.forks(), 0);
            std::mem::swap(&mut u, &mut t.w.store);
            let b = t.states(&new, 1, on, (&first, true), other(3));
            t.states(&new, 2, Some(&b), (&[added], true), ROOT);
            t.nobody_is_fooled(&format!("two by device {n}, on {knows:?}"));
        }
    }
}

/// The device was added long before, or is one that claims to have been.
#[test]
fn a_device_kept_in_reserve_cant_overrule_the_first_one() {
    for n in 0..2 {
        let mut t = theft();
        let (server, new) = (dup(&t.server), dup(&t.others[n]));
        let first = [t.before];
        let added = t.adds(&new, t.before);
        let gone = [t.removed];
        let both = [t.removed, added];
        let s1 = t.states(&server, 1, None, (&first, false), other(1));
        t.states(&server, 2, Some(&s1), (&gone, false), other(2));
        let b = t.states(&new, 1, None, (&[added], true), ROOT);
        t.states(&new, 2, Some(&b), (&both, true), ROOT);
        t.nobody_is_fooled(&format!("device {n}"));
    }
}

/// Its first device never says when it had the removal, and the next one
/// says that. Once the thief has written something, the first goes on.
#[test]
fn a_line_that_was_left_cant_be_finished_later() {
    for n in 0..2 {
        for knows in [false, true] {
            let mut t = theft();
            let (server, new) = (dup(&t.server), dup(&t.others[n]));
            let first = [t.before];
            let s1 = t.states(&server, 1, None, (&first, false), other(1));
            let added = t.adds(&new, t.removed);
            t.states(&new, 1, knows.then_some(&s1), (&[added], false), other(5));
            assert_eq!(t.letter(), Standing::Refused);
            assert_eq!(t.side(), Side::After);
            let s2 = t.states(&server, 2, Some(&s1), (&first, true), ROOT);
            t.states(&server, 3, Some(&s2), (&[added], true), ROOT);
            t.nobody_is_fooled(&format!("device {n}, knows {knows}"));
        }
    }
}

/// It proves itself a liar with one device, so that only what the other
/// one says is left.
#[test]
fn a_fork_on_purpose_takes_nothing_back() {
    for n in 0..2 {
        let mut t = theft();
        let (server, new) = (dup(&t.server), dup(&t.others[n]));
        let (first, gone) = ([t.before], [t.removed]);
        let s1 = t.states(&server, 1, None, (&first, false), other(1));
        t.states(&server, 2, Some(&s1), (&gone, false), other(2));
        let added = t.adds(&new, t.removed);
        let b = t.states(&new, 1, Some(&s1), (&first, true), other(3));
        t.states(&new, 2, Some(&b), (&[added], true), ROOT);
        t.states(&server, 2, Some(&s1), (&gone, false), other(4));
        assert_eq!(t.forks(), 1);
        t.nobody_is_fooled(&format!("device {n}"));
        // The owner's app decides then, as for any server that lies.
        let owner = dup(&t.owner);
        let o1 = t.states(&owner, 1, None, (&first, false), Hash::ZERO);
        t.states(&owner, 2, Some(&o1), (&gone, false), Hash::ZERO);
        assert_eq!(t.side(), Side::After);
    }
    // The other way round: the first rests, the new one says no, and forks.
    let mut t = theft();
    let (server, new) = (dup(&t.server), dup(&t.others[0]));
    let first = [t.before];
    let s1 = t.states(&server, 1, None, (&first, false), other(1));
    let added = t.adds(&new, t.removed);
    for n in 5..7 {
        t.states(&new, 1, Some(&s1), (&[added], false), other(n));
    }
    assert_eq!(t.forks(), 1);
    let s2 = t.states(&server, 2, Some(&s1), (&first, true), ROOT);
    t.states(&server, 3, Some(&s2), (&[added], true), ROOT);
    t.nobody_is_fooled("rested");
}

/// An honest server that goes on as a new device: what the first one said
/// stays, whichever key sorts first and whatever arrives first.
#[test]
fn a_new_device_goes_on_where_the_last_one_was() {
    for n in 0..2 {
        for had in [false, true] {
            let mut t = theft();
            let (server, new) = (dup(&t.server), dup(&t.others[n]));
            let (first, gone) = ([t.before], [t.removed]);
            let mail = if had { ROOT } else { other(2) };
            let s1 = t.sign(&server, 1, None, (&first, had), other(1));
            let s2 = t.sign(&server, 2, Some(&s1), (&gone, true), mail);
            let added = t.adds(&new, t.removed);
            let b1 = t.sign(&new, 1, Some(&s2), (&[added], true), other(3));
            let b2 = t.sign(&new, 2, Some(&b1), (&[added], true), other(4));
            for order in [[0, 1, 2, 3], [3, 2, 1, 0], [2, 0, 3, 1]] {
                let mut u = t.w.store.clone();
                for s in order.map(|n| [&s1, &s2, &b1, &b2][n]) {
                    u.add_statement(s.clone());
                }
                std::mem::swap(&mut u, &mut t.w.store);
                let when = format!("device {n}, had {had}, {order:?}");
                let (letter, side) = if had {
                    (Standing::Counts, Side::Before)
                } else {
                    (Standing::Refused, Side::After)
                };
                assert_eq!((t.letter(), t.side()), (letter, side), "{when}");
                assert_eq!(t.forks(), 0, "{when}");
                // What it builds on stays on the disk and is told.
                let kept = t.w.store.statement_ids();
                assert!(kept.contains(&s2.id()), "{when}");
                assert!(t.w.store.open_statement_ids().contains(&s2.id()));
                std::mem::swap(&mut u, &mut t.w.store);
            }
        }
    }
}

/// It was put back from an old copy, and somebody still brings what it had
/// said since. It doesn't look like a liar, and what it had said counts
/// again where the new device doesn't deny it.
#[test]
fn what_a_restored_server_didnt_know_makes_it_no_liar() {
    for n in 0..2 {
        let mut t = theft();
        let (server, new) = (dup(&t.server), dup(&t.others[n]));
        let (first, gone) = ([t.before], [t.removed]);
        // The copy knows this one.
        let s1 = t.states(&server, 1, None, (&first, false), other(1));
        // The message came, the copy is older, and the removal came after.
        let s2 = t.sign(&server, 2, Some(&s1), (&first, true), other(2));
        let s3 = t.sign(&server, 3, Some(&s2), (&gone, true), other(3));
        let added = t.adds(&new, t.removed);
        // It has the message back when it starts.
        let b1 = t.states(&new, 1, Some(&s1), (&[added], true), other(4));
        t.states(&new, 2, Some(&b1), (&[added], true), other(5));
        // It can't say which came first.
        assert_eq!(t.side(), Side::After, "a tie");
        t.w.store.add_statement(s3);
        t.w.store.add_statement(s2);
        assert_eq!(t.forks(), 0);
        assert_eq!(t.side(), Side::Before, "somebody still had its word");
        assert_eq!(t.w.status(&t.msg), EntryStatus::Valid);
    }
}

/// It goes on without having all entries back that the last one had listed.
/// It has nothing to say about what that one had stated already.
#[test]
fn a_new_device_that_lacks_a_message_doesnt_deny_it() {
    let mut t = theft();
    let (server, new) = (dup(&t.server), dup(&t.others[0]));
    let (first, gone) = ([t.before], [t.removed]);
    let s1 = t.states(&server, 1, None, (&first, true), other(1));
    let s2 = t.states(&server, 2, Some(&s1), (&gone, true), other(2));
    let added = t.adds(&new, t.removed);
    t.states(&new, 1, Some(&s2), (&[added], false), other(3));
    assert_eq!(t.side(), Side::Before);
    assert_eq!(t.forks(), 0);
}

/// Of the last statement of the old device, which only had new messages,
/// the new one makes a boundary. It stays on the disk, whatever else of the
/// old one turns up.
#[test]
fn what_a_new_device_builds_on_stays() {
    let mut t = theft();
    let (server, new) = (dup(&t.server), dup(&t.others[1]));
    let added = t.adds(&new, t.removed);
    let first = [t.before];
    let s1 = t.states(&server, 1, None, (&first, false), other(1));
    let s2 = t.states(&server, 2, Some(&s1), (&first, true), other(2));
    t.states(&new, 1, Some(&s2), (&[added], true), other(4));
    t.states(&server, 3, Some(&s2), (&first, true), other(3));
    let kept = t.w.store.statement_ids();
    assert!(kept.contains(&s2.id()));
    assert_eq!(kept, t.w.store.open_statement_ids(), "everybody is told");
    assert_eq!(t.side(), Side::Before);
}

/// The new device says when it had the phone's removal. The letter waited at
/// an earlier one, which the old device had stated.
#[test]
fn a_line_goes_on_across_devices() {
    let mut t = theft();
    let (server, new) = (dup(&t.server), dup(&t.others[0]));
    let owner = dup(&t.owner);
    let tablet = owner.device(77);
    let has = t.w.add_device(&owner, &tablet, &[t.before]);
    let earlier = t.w.remove_device(&owner, &tablet, &[has]);
    let s1 = t.states(&server, 1, None, (&[has], false), other(1));
    let s2 = t.states(&server, 2, Some(&s1), (&[earlier], false), ROOT);
    let added = t.adds(&new, earlier);
    let b1 = t.states(&new, 1, Some(&s2), (&[added], false), other(3));
    let both = [added, t.removed];
    t.states(&new, 2, Some(&b1), (&both, false), other(4));
    assert_eq!(t.letter(), Standing::Counts);
}

/// One device says "before", and of another only the second half is here.
/// Nothing is accepted that would be taken back a moment later.
#[test]
fn half_a_word_is_waited_for() {
    for n in 0..2 {
        let mut t = theft();
        let (server, new) = (dup(&t.server), dup(&t.others[n]));
        let (first, gone) = ([t.before], [t.removed]);
        let added = t.adds(&new, t.removed);
        let s1 = t.states(&server, 1, None, (&first, true), other(1));
        t.states(&server, 2, Some(&s1), (&gone, true), other(2));
        assert_eq!(t.side(), Side::Before);
        let b1 = t.sign(&new, 1, None, (&first, false), other(3));
        t.states(&new, 2, Some(&b1), (&[added], false), other(4));
        assert_eq!(t.side(), Side::Undecided, "device {n}");
        t.w.store.add_statement(b1);
        assert_eq!(t.side(), Side::After, "device {n}");
    }
}

/// Two servers in the list, then only the second. At each removal the first
/// one in the list at that time decides, and no other server that is lying.
#[test]
fn of_two_servers_the_first_at_that_time_decides() {
    let mut t = theft();
    let (owner, server) = (dup(&t.owner), dup(&t.server));
    let c = t.w.community;
    let second = t.w.identity(95, &[t.before]);
    let joined = t.w.add(&owner, &second, &[second.id]);
    let list = |servers| Body::ServerList(ServerList { servers });
    let both = t.w.mem(&owner, list(vec![server.id, second.id]), &[joined]);
    // Two more devices of Carol's, removed under each of the lists.
    let carol = dup(&t.carol);
    let (one, two) = (carol.device(41), carol.device(42));
    let has = t.w.add_device(&carol, &one, &[both]);
    let has = t.w.add_device(&carol, &two, &[has]);
    let late = [&one, &two].map(|d| t.w.say(d, t.ch, "late", &[], &[has]));
    let gone_one = t.w.remove_device(&carol, &one, &[has]);
    let only = t.w.mem(&owner, list(vec![second.id]), &[gone_one]);
    let gone_two = t.w.remove_device(&carol, &two, &[only]);
    // `says` whether it lists the late messages with the last statement
    // before the removal, and so claims that it had them.
    let mut line = |by: &Person, says: bool, order: &[EntryId]| {
        let mut prev: Option<HeadsStatement> = None;
        for (n, head) in order.iter().enumerate() {
            let mut logs = vec![LogHeads {
                log: c,
                heads: vec![*head],
            }];
            if says {
                logs.push(LogHeads {
                    log: t.ch,
                    heads: late.to_vec(),
                });
            }
            let id = prev.as_ref().map(HeadsStatement::id);
            let s = HeadsStatement::sign(&by.key, c, by.id, n as u64 + 1, id, logs);
            t.w.store.add_statement(s.clone());
            prev = Some(s);
        }
    };
    let order = [has, gone_one, only, gone_two];
    line(&second, true, &order);
    line(&server, false, &order);
    let side = |y: &EntryId, n: usize| t.w.store.anchor_side(y, &late[n]);
    assert_eq!(
        side(&gone_one, 0),
        Some(Side::After),
        "the first one's word"
    );
    assert_eq!(
        side(&gone_two, 1),
        Some(Side::Before),
        "the second is alone"
    );
    assert_eq!(t.forks(), 0);
}

/// Whoever has the old machine can make its word worthless, until the old
/// device is taken away. After that, no longer.
#[test]
fn a_device_that_was_taken_away_silences_nobody() {
    let mut t = theft();
    let (server, new) = (dup(&t.server), dup(&t.others[1]));
    let s1 = t.states(&server, 1, None, (&[t.before], false), other(1));
    let added = t.adds(&new, t.removed);
    let b1 = t.states(&new, 1, Some(&s1), (&[added], false), other(2));
    let retired = t.w.remove_device(&new, &server, &[added]);
    let b2 = t.states(&new, 2, Some(&b1), (&[retired], false), other(3));
    // A second phone, removed after that.
    let carol = dup(&t.carol);
    let tablet = carol.device(32);
    let has = t.w.add_device(&carol, &tablet, &[retired]);
    let b3 = t.states(&new, 3, Some(&b2), (&[has], false), other(4));
    let msg = t.w.say(&tablet, t.ch, "real", &[], &[has]);
    let c = t.w.community;
    let gone = t.w.remove_device(&carol, &tablet, &[has]);
    let (mut seq, mut prev) = (3, b3);
    for heads in [has, gone] {
        seq += 1;
        let logs = [(c, vec![heads]), (t.ch, vec![msg])];
        let logs = logs.map(|(log, heads)| LogHeads { log, heads }).to_vec();
        let id = Some(prev.id());
        prev = HeadsStatement::sign(&new.key, c, new.id, seq, id, logs);
        t.w.store.add_statement(prev.clone());
    }
    assert_eq!(t.w.store.anchor_side(&gone, &msg), Some(Side::Before));
    // The thief of the old machine signs a second first statement.
    t.states(&server, 1, None, (&[t.before], false), other(9));
    assert_eq!(t.forks(), 1);
    assert_eq!(t.w.store.anchor_side(&gone, &msg), Some(Side::Before));
    // What was put out before that has lost its word.
    t.nobody_is_fooled("before it was taken away");
}
