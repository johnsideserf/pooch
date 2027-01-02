//! What a server can and can't change afterwards about what it stated: with
//! a free number, with another device, with a line that it left unfinished.
//! And what an honest one that goes on as a new device keeps.
//!
//! The attacks are all the same story. Carol's phone was stolen and
//! removed. Whoever has it writes something that names only what was there
//! before, and the server, which works together with them, wants everybody
//! to believe that it had this before the removal. They do the same with a
//! private letter, which is in no log: that it waited in the mailbox.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::*;
use pooch_log::{
    CommunityStore, EntryStatus, Letter, Side, Standing, StatementAdded, StatementChange,
    StatementLimits,
};
use pooch_wire::body::*;
use pooch_wire::statement::{HeadsStatement, LogHeads, StatementDelta};
use pooch_wire::{EntryId, Hash};
use proptest::prelude::*;
use std::collections::{BTreeMap, BTreeSet};

struct Theft {
    w: World,
    ch: EntryId,
    owner: Person,
    alice: Person,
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
    let (mut w, owner, alice, _bob, carol, ch) = community();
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
        alice,
        server,
        others: [below, above],
        carol,
        phone,
        before,
        removed,
        msg,
    }
}

/// What the mailbox of a server says if the thief's letter is in it.
const ROOT: Hash = Hash([0x55; 32]);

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
        HeadsStatement::sign(&by.key, c, by.id, seq, prev, logs)
    }

    /// Signs a statement and gives it to everybody.
    fn states(
        &mut self,
        by: &Person,
        seq: u64,
        prev: Option<&HeadsStatement>,
        lists: Lists<'_>,
    ) -> HeadsStatement {
        let s = self.sign(by, seq, prev, lists);
        self.w.store.add_statement(s.clone());
        s
    }

    /// The server adds `new` to its devices, on top of `on`.
    fn adds(&mut self, new: &Person, on: EntryId) -> EntryId {
        let server = dup(&self.server);
        self.w.add_device(&server, new, &[on])
    }

    fn side(&self) -> Side {
        self.w.store.anchor_side(&self.removed, &self.msg).unwrap()
    }

    /// Whether somebody with this store believes that the thief's letter,
    /// which names [`ROOT`], waited before the removal.
    fn letter_at(&self, store: &CommunityStore) -> Side {
        let standing = store.letter_standing(&Letter {
            author: &self.carol.id,
            device: &self.phone.key.public(),
            heads: &[self.before],
            had: &[self.removed],
            root: Some(&ROOT),
        });
        match standing {
            Standing::Counts => Side::Before,
            Standing::Refused => Side::After,
            Standing::Waits => Side::Undecided,
            _ => panic!("{standing:?}"),
        }
    }

    fn letter(&self) -> Side {
        self.letter_at(&self.w.store)
    }

    fn forks(&self) -> usize {
        self.w.store.statement_forks().len()
    }

    /// What signers who do whatever helps sign, one after the other. The
    /// message is there from the statement `written` on.
    fn sign_all(
        &self,
        plan: &[Any],
        written: usize,
        devices: &[Person],
        heads: &[Vec<EntryId>; 4],
    ) -> Vec<HeadsStatement> {
        let mut signed: Vec<HeadsStatement> = Vec::new();
        for (n, a) in plan.iter().enumerate() {
            let s = self.sign_next(a, &signed, n >= written, devices, heads);
            signed.push(s);
        }
        signed
    }

    /// The next one of them. The message is `there` or not.
    fn sign_next(
        &self,
        a: &Any,
        signed: &[HeadsStatement],
        there: bool,
        devices: &[Person],
        heads: &[Vec<EntryId>; 4],
    ) -> HeadsStatement {
        let mine = signed
            .iter()
            .rev()
            .find(|s| s.device == devices[a.by].key.public());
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
        let c = self.w.community;
        let mut logs = vec![LogHeads {
            log: c,
            heads: heads[a.heads].clone(),
        }];
        if a.with_msg && there {
            logs.push(LogHeads {
                log: self.ch,
                heads: vec![self.msg],
            });
        }
        let nobodys = Hash([a.hides; 32]);
        match a.hides {
            0..5 => {}
            5 => logs[0].heads.push(nobodys),
            6 => logs.push(LogHeads {
                log: self.ch,
                heads: vec![nobodys],
            }),
            _ => logs.push(LogHeads {
                log: Hash([200; 32]),
                heads: vec![nobodys],
            }),
        }
        let by = &devices[a.by];
        let mail = if a.root && there { ROOT } else { nobodys };
        let at = (seq, prev, of(&a.step));
        HeadsStatement::sign_with_mail(&by.key, c, by.id, at, mail, logs)
    }

    /// The message isn't believed.
    fn nobody_is_fooled(&self, when: &str) {
        assert_ne!(self.letter(), Side::Before, "{when}");
        assert_ne!(self.side(), Side::Before, "{when}");
        assert_ne!(self.w.status(&self.msg), EntryStatus::Valid, "{when}");
    }
}

/// One statement of a server that signs whatever helps.
#[derive(Clone, Debug)]
struct Any {
    /// Which device.
    by: usize,
    /// With the number and the `prev` that belong there, not these.
    next: bool,
    seq: u64,
    /// One of those signed so far, or none.
    prev: Option<prop::sample::Index>,
    /// Which heads of the membership log, and whether the message.
    heads: usize,
    with_msg: bool,
    /// From 5 on, it lists something that nobody has: in the membership log
    /// (5), in the channel (6), in a log of its own.
    hides: u8,
    /// With the thief's letter in the tree, and its `step`: as `prev`.
    root: bool,
    step: Option<prop::sample::Index>,
}

fn any_statement(devices: usize) -> impl Strategy<Value = Any> {
    let prev = || prop::option::weighted(0.8, any::<prop::sample::Index>());
    let mail = (prop::bool::weighted(0.3), prev());
    let what = (0..4usize, any::<bool>(), 0..10u8, mail);
    let next = prop::bool::weighted(0.6);
    (0..devices, 1..5u64, prev(), what, next).prop_map(
        |(by, seq, prev, (heads, with_msg, hides, (root, step)), next)| Any {
            by,
            next,
            seq,
            prev,
            heads,
            with_msg,
            hides,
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
        plan in prop::collection::vec(any_statement(3), 1..14),
        written in 0..8usize,
        sort in prop::collection::vec(any::<u32>(), 14),
        reserve in any::<bool>(),
        lapse in any::<bool>(),
        between in any::<prop::sample::Index>(),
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
        let signed = t.sign_all(&plan, written, &devices, &heads);
        let empty = t.w.store.clone();
        let (mut side, mut letter) = (false, false);
        for (n, s) in signed.iter().enumerate() {
            if n == written {
                side = t.side() == Side::After;
                letter = t.letter() == Side::After;
            }
            t.w.store.add_statement(s.clone());
            prop_assert!(!(side && t.side() == Side::Before), "side, at {n}");
            prop_assert!(!(letter && t.letter() == Side::Before), "letter, at {n}");
            // What it remembers is what it would work out now: a copy of the
            // store starts without any answers.
            let mut u = t.w.store.clone();
            std::mem::swap(&mut u, &mut t.w.store);
            let anew = (t.side(), t.letter());
            std::mem::swap(&mut u, &mut t.w.store);
            prop_assert_eq!((t.side(), t.letter()), anew, "remembered, at {}", n);
        }
        let (one, its) = (t.side(), t.letter());
        t.w.store = empty;
        let mut order: Vec<_> = signed.iter().zip(&sort).collect();
        order.sort_by_key(|(_, n)| **n);
        for (s, _) in order {
            t.w.store.add_statement(s.clone());
        }
        prop_assert_eq!((t.side(), t.letter()), (one, its));
        // The same for whoever gets them while entries are still to come,
        // and once more afterwards.
        let all = t.w.entries.clone();
        let mut other = CommunityStore::new(all[0].bytes()).unwrap();
        for (n, e) in all.iter().enumerate().skip(1) {
            other.insert(e.bytes()).unwrap();
            if n == between.index(all.len()).max(1) {
                signed.iter().for_each(|s| { other.add_statement(s.clone()); });
            }
        }
        signed.iter().for_each(|s| { other.add_statement(s.clone()); });
        prop_assert_eq!(other.anchor_side(&t.removed, &t.msg), Some(one), "early");
        prop_assert_eq!(t.letter_at(&other), its, "early");
        // It takes back a part of its own history.
        if reserve && lapse {
            t.w.remove_device(&others[0], &devices[0], &[low]);
            prop_assert!(!(one == Side::After && t.side() == Side::Before), "taken back");
            prop_assert!(!(its == Side::After && t.letter() == Side::Before), "taken back");
        }
    }
}

/// What a store has on its disk.
#[derive(Default)]
struct Disk {
    kept: BTreeMap<Hash, StatementDelta>,
    gone: BTreeMap<Hash, Option<BTreeSet<EntryId>>>,
    missed: BTreeMap<pooch_log::Chain, u64>,
    forked: BTreeSet<pooch_log::Chain>,
}

impl Disk {
    fn write(&mut self, store: &mut CommunityStore) {
        for c in store.take_statement_changes() {
            match c {
                StatementChange::Keep(d) => drop(self.kept.insert(d.id(), *d)),
                StatementChange::Drop(id) => drop(self.kept.remove(&id)),
                StatementChange::Forgotten(who, about) => drop(self.gone.insert(who, about)),
                StatementChange::Missed(chain, seq) => drop(self.missed.insert(chain, seq)),
                StatementChange::Forked(chain) => drop(self.forked.insert(chain)),
            }
        }
    }

    fn read(&self, store: &mut CommunityStore) {
        for (who, about) in &self.gone {
            store.restore_forgotten(*who, about.clone());
        }
        for (chain, seq) in &self.missed {
            store.restore_missed(*chain, *seq);
        }
        store.restore_statements(self.kept.values().cloned().collect());
        self.forked.iter().for_each(|c| store.restore_forked(*c));
        store.enable_statement_journal();
    }
}

/// `to` gets what `from` keeps, as it would ask for it: twice, because what
/// it has room for may depend on what comes later.
fn hands_over(from: &CommunityStore, to: &mut CommunityStore) {
    let mut all: Vec<HeadsStatement> = from.statements().cloned().collect();
    all.sort_by_key(|s| (s.chain(), s.seq));
    for s in all.iter().chain(&all) {
        to.add_statement(s.clone());
    }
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

    /// The same signers, two of them admins, and one app with room for next
    /// to nothing. What it had to let go of never makes it say the opposite
    /// of an app that keeps everything: it says the same, or that it can't
    /// tell. Nor does a start from its disk, and nothing that the server said
    /// after the removal is turned round by it.
    #[test]
    fn whoever_has_little_room_says_the_same_or_nothing(
        plan in prop::collection::vec(any_statement(5), 1..24),
        written in 0..8usize,
        restart in 0..24usize,
        (server, other, others) in (3_000..40_000usize, 3_000..30_000usize, 3_000..40_000usize),
        alone in any::<bool>(),
    ) {
        let mut t = theft();
        let others_devices = [dup(&t.others[0]), dup(&t.others[1])];
        let low = t.adds(&others_devices[0], t.before);
        let high = t.adds(&others_devices[1], low);
        let mut devices = vec![dup(&t.server), dup(&others_devices[0]), dup(&others_devices[1])];
        // Alone, only the server speaks.
        devices.extend(if alone { [dup(&t.server), dup(&t.server)] } else { [dup(&t.owner), dup(&t.alice)] });
        let heads = [vec![t.before], vec![t.removed], vec![high], vec![t.removed, high]];
        let signed = t.sign_all(&plan, written, &devices, &heads);
        let limits = StatementLimits { server, other, others, aside: other / 3, ..StatementLimits::default() };
        for about in 0..2 {
        let side = |s: &CommunityStore| match about {
            0 => s.anchor_side(&t.removed, &t.msg).unwrap(),
            _ => t.letter_at(s),
        };
        let differ = |a: Side, b: Side| a != b && a != Side::Undecided && b != Side::Undecided;
        let new_store = || deliver_in_order(&t.w.entries[0], &t.w.entries);
        let (mut all, mut few, mut disk) = (new_store(), new_store(), Disk::default());
        few.limit_statements(limits);
        few.enable_statement_journal();
        let mut was_after = false;
        for (n, s) in signed.iter().enumerate() {
            if n == written {
                was_after = side(&few) == Side::After;
            }
            all.add_statement(s.clone());
            few.add_statement(s.clone());
            disk.write(&mut few);
            if n == restart {
                few = new_store();
                few.limit_statements(limits);
                disk.read(&mut few);
            }
            prop_assert!(!(side(&few) == Side::Before && side(&all) == Side::After), "at {n}");
            if alone {
                prop_assert!(!(was_after && side(&few) == Side::Before), "turned round at {n}");
            }
        }
        // A copy of its disk says the same as it does, or less.
        let mut copy = new_store();
        copy.limit_statements(limits);
        disk.read(&mut copy);
        prop_assert!(!differ(side(&few), side(&copy)), "after a start");
        for _ in 0..2 {
            hands_over(&all, &mut few);
            hands_over(&few, &mut all);
        }
        prop_assert!(!differ(side(&few), side(&all)), "{:?} {:?}", side(&few), side(&all));
        }
    }
}

/// What happens in the next test, in its order.
#[derive(Clone, Debug)]
enum Act {
    /// A device states something, with so many logs that nobody has.
    States(Any, u32),
    /// A device is taken away.
    Removes(usize),
    /// Somebody tries to bring it back.
    Returns(usize),
    /// Somebody becomes an admin.
    Admin,
    /// The app is started again, with room for so many bytes.
    Starts(usize),
}

/// The way to replace what a device had said, with something left out or
/// more or less of it: a device covers the removal, maybe another one builds
/// on it, maybe it contradicts itself. It is taken away, the others say so
/// much that something has to go, the app starts again, and one of them says
/// something else in its place.
fn thefts() -> impl Strategy<Value = Vec<Act>> {
    let says = |by, next, prev, heads, with_msg, logs| {
        let a = Any {
            by,
            next,
            seq: 1,
            prev,
            heads,
            with_msg,
            hides: 0,
            root: with_msg,
            step: prev,
        };
        Act::States(a, logs)
    };
    let maybe = |p: f64| prop::bool::weighted(p);
    let logs = || prop_oneof![1 => Just(0u32), 3 => 300..990u32];
    let what = (maybe(0.5), maybe(0.5), maybe(0.9), maybe(0.3), maybe(0.6));
    let sizes = (
        logs(),
        logs(),
        prop::collection::vec((2..5usize, 300..990u32), 1..6),
        logs(),
    );
    let rooms = (
        prop::option::weighted(0.8, 60_000..1_000_000usize),
        1..6usize,
    );
    let which = (
        any::<prop::sample::Index>(),
        prop::option::weighted(0.3, 0..12usize),
    );
    (what, sizes, rooms, which).prop_map(
        move |(
            (builds, forks, gone, more_gone, again),
            (one, two, long, fork),
            (room, by),
            (on, without),
        )| {
            let mut out = vec![says(0, true, None, 0, false, one)];
            out.push(says(0, true, None, if builds { 0 } else { 1 }, false, two));
            if builds {
                out.push(says(1, true, Some(on), 1, false, 0));
                out.push(says(1, true, None, 1, true, 0));
            }
            if forks {
                out.push(says(0, false, None, 0, false, fork));
            }
            if gone {
                out.push(Act::Removes(0));
            }
            out.extend(
                long.iter()
                    .map(|(by, n)| says(*by, true, None, 0, false, *n)),
            );
            if more_gone {
                out.extend([2, 3, 4].map(Act::Removes));
            }
            out.extend(room.map(Act::Starts));
            if again {
                out.push(says(1, true, None, 1, true, 300));
            }
            out.push(says(by, false, None, 0, true, 0));
            out.push(says(by, true, None, 1, true, 0));
            if let Some(n) = without.filter(|n| *n < out.len()) {
                out.remove(n);
            }
            out
        },
    )
}

/// The way to have an app take half of what a signer said for all of it:
/// three devices say something short or long, the app starts with little room,
/// they go on, and the app starts with more.
fn starts_again() -> impl Strategy<Value = Vec<Act>> {
    let one = || {
        let logs = prop_oneof![Just(0u32), 200..600u32];
        (any_statement(3), prop::bool::weighted(0.8), logs).prop_map(|(mut a, next, logs)| {
            (a.next, a.hides) = (next, 0);
            // (Before the removal, or after it.)
            a.heads = [0, 1, 0, 2][a.heads];
            Act::States(a, logs)
        })
    };
    let some = |most| prop::collection::vec(one(), 1..most);
    let room = |r: std::ops::Range<usize>| r.prop_map(Act::Starts);
    let parts = (
        some(4),
        room(10_000..120_000),
        some(3),
        room(60_000..1_000_000),
        prop::collection::vec(one(), 0..3),
    );
    parts.prop_map(|(a, b, c, d, e)| [a, vec![b], c, vec![d], e].concat())
}

/// A few statements of the devices from `by` on, then maybe a removal, long
/// statements of others, a start, and statements again: all in any order
/// only now and then, because hardly anything happens then.
fn acts() -> impl Strategy<Value = Vec<Act>> {
    let some = |by: std::ops::Range<usize>, many| {
        let one = any_statement(by.len()).prop_map(move |mut a| {
            a.by += by.start;
            Act::States(a, 0)
        });
        prop::collection::vec(one, many)
    };
    let long = |many| {
        let one = (any_statement(3), 300..990u32).prop_map(|(mut a, logs)| {
            (a.by, a.next, a.hides) = (a.by + 2, true, 0);
            Act::States(a, logs)
        });
        prop::collection::vec(one, many)
    };
    let changes = prop_oneof![
        4 => (0..5usize).prop_map(Act::Removes),
        1 => (0..5usize).prop_map(Act::Returns),
        1 => Just(Act::Admin),
    ];
    let changes = || prop::collection::vec(changes.clone(), 0..3);
    let start = prop::option::of((30_000..1_000_000usize).prop_map(Act::Starts));
    let parts = (
        some(0..2, 1..7),
        changes(),
        long(0..6),
        start.clone(),
        changes(),
        long(0..3),
        start,
        some(0..6, 0..7),
    );
    let all = parts.prop_map(|(a, b, c, d, e, f, g, h)| {
        let d = d.into_iter().collect();
        let g = g.into_iter().collect();
        [a, b, c, d, e, f, g, h].concat()
    });
    let all = all.boxed();
    prop_oneof![5 => all.clone(), 1 => all.prop_shuffle(), 4 => thefts(), 3 => starts_again()]
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: std::env::var("PROPTEST_CASES")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(100),
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    /// A signer with six devices loses some of them and takes more room than
    /// there is, in whatever order. If it had stated the removal before the
    /// message was written, no app ever hears "before" from it, also after a
    /// start, and an app with little room never says the opposite of one with
    /// a lot.
    #[test]
    fn whoever_loses_devices_and_room_turns_nothing_round(
        acts in acts(),
        room in 60_000..1_000_000usize,
        message in prop_oneof![Just(0usize), 0..8usize],
    ) {
        turns_nothing_round(&acts, room, message)?;
    }
}

/// What the test above asks of one history.
fn turns_nothing_round(acts: &[Act], room: usize, message: usize) -> Result<(), TestCaseError> {
    let mut t = theft();
    let mut devices = vec![dup(&t.server)];
    devices.extend((0..5).map(|n| t.server.device(210 + n)));
    let mut on = t.before;
    for d in &devices[1..] {
        on = t.adds(d, on);
    }
    let limits = |server| StatementLimits {
        server,
        other: server,
        ..StatementLimits::default()
    };
    let side = |t: &Theft, s: &CommunityStore| {
        [s.anchor_side(&t.removed, &t.msg).unwrap(), t.letter_at(s)]
    };
    let mut end = vec![t.removed, on];
    let store = |t: &Theft| deliver_in_order(&t.w.entries[0], &t.w.entries);
    let (mut all, mut few, mut disk) = (store(&t), store(&t), Disk::default());
    few.limit_statements(limits(room));
    few.enable_statement_journal();
    let mut signed: Vec<HeadsStatement> = Vec::new();
    let (mut after, mut written) = ([[false; 2]; 2], false);
    for (n, act) in acts.iter().enumerate() {
        if n == message {
            // (An "after" that comes later can be a tie, and then the
            // next one is asked.)
            (after, written) = (
                [side(&t, &all), side(&t, &few)].map(|s| s.map(|s| s == Side::After)),
                true,
            );
        }
        let mut change = None;
        match act {
            Act::States(a, junk) => {
                let latest = [end.clone(), vec![on]];
                let heads = [
                    vec![on],
                    vec![t.removed, on],
                    latest[0].clone(),
                    latest[1].clone(),
                ];
                let mut s = t.sign_next(a, &signed, written, &devices, &heads);
                if *junk > 0 {
                    let made_up = |l: u32| {
                        let mut h = [150; 32];
                        h[..4].copy_from_slice(&l.to_be_bytes());
                        let mut e = h;
                        e[4..8].copy_from_slice(&(n as u32).to_be_bytes());
                        LogHeads {
                            log: Hash(h),
                            heads: vec![Hash(e)],
                        }
                    };
                    let mut logs: Vec<LogHeads> = s.logs.iter().map(|l| (**l).clone()).collect();
                    logs.extend((0..*junk).map(made_up));
                    let key = &devices[a.by].key;
                    let at = (s.seq, s.prev, s.step);
                    s = HeadsStatement::sign_with_mail(
                        key,
                        s.community,
                        s.signer,
                        at,
                        s.mail,
                        logs,
                    );
                }
                signed.push(s.clone());
                all.add_statement(s.clone());
                few.add_statement(s);
            }
            Act::Removes(d) => {
                let by = dup(&devices[(d + 1) % 6]);
                change = Some(t.w.remove_device(&by, &devices[*d], &end));
            }
            Act::Returns(d) => {
                let by = dup(&devices[(d + 1) % 6]);
                change = Some(t.w.add_device(&by, &devices[*d], &end));
            }
            Act::Admin => {
                let (owner, carol) = (dup(&t.owner), dup(&t.carol));
                change = Some(t.w.role(&owner, &carol, Role::Admin, &end));
            }
            Act::Starts(room) => {
                few = store(&t);
                few.limit_statements(limits(*room));
                disk.read(&mut few);
            }
        }
        if let Some(id) = change {
            let e = t.w.entries.last().unwrap().bytes().to_vec();
            all.insert(&e).unwrap();
            few.insert(&e).unwrap();
            end = vec![id];
        }
        disk.write(&mut few);
        let now = [side(&t, &all), side(&t, &few)];
        // (0: the message, 1: the letter.)
        for about in 0..2 {
            let each = now.map(|s| s[about]);
            prop_assert!(
                each != [Side::After, Side::Before],
                "the opposite, at {n}, {about}"
            );
            prop_assert!(
                each != [Side::Before, Side::After],
                "the opposite, at {n}, {about}"
            );
            for (now, after) in each.iter().zip(after) {
                prop_assert!(
                    !(after[about] && *now == Side::Before),
                    "turned round at {n}, {about}"
                );
            }
        }
    }
    Ok(())
}

/// One of them that says `next`, with `logs` that nobody has. `on`: its
/// first builds on the first statement there is.
fn says(by: usize, next: bool, on: bool, heads: usize, with_msg: bool, logs: u32) -> Act {
    use proptest::strategy::ValueTree;
    // (The smallest one is the first of whatever it is asked about.)
    let first = || {
        let mut runner = prop::test_runner::TestRunner::deterministic();
        let mut index = any::<prop::sample::Index>().new_tree(&mut runner).unwrap();
        while index.simplify() {}
        index.current()
    };
    let a = Any {
        by,
        next,
        seq: 1,
        prev: on.then(first),
        heads,
        with_msg,
        hides: 0,
        root: false,
        step: None,
    };
    Act::States(a, logs)
}

/// What the random test has found, as it was found.
#[test]
fn what_was_found_turns_nothing_round() {
    let long_run = [
        says(0, false, false, 1, true, 0),
        says(4, true, false, 0, true, 300),
        Act::Starts(30_000),
        says(4, true, false, 1, true, 300),
        Act::Starts(73_162),
    ];
    turns_nothing_round(&long_run, 73_162, 0).unwrap();
    let short_run = [
        says(0, false, false, 0, true, 0),
        says(4, true, false, 3, false, 300),
        says(3, true, true, 1, false, 566),
        Act::Starts(30_000),
        says(4, true, false, 1, false, 883),
        Act::Starts(674_388),
    ];
    turns_nothing_round(&short_run, 687_467, 0).unwrap();
}

/// An app starts from `disk`, with room for so many bytes of each signer.
fn starts(t: &Theft, disk: &Disk, room: usize) -> CommunityStore {
    let mut app = deliver_in_order(&t.w.entries[0], &t.w.entries);
    app.limit_statements(StatementLimits {
        server: room,
        other: room,
        ..StatementLimits::default()
    });
    disk.read(&mut app);
    app
}

/// `s` with so many logs more that nobody else has heard of.
fn with_logs(s: &HeadsStatement, by: &Person, more: u32) -> HeadsStatement {
    let mut logs: Vec<LogHeads> = s.logs.iter().map(|l| (**l).clone()).collect();
    logs.extend((0..more).map(|n| {
        let mut id = [150; 32];
        id[..4].copy_from_slice(&n.to_be_bytes());
        LogHeads {
            log: Hash(id),
            heads: vec![Hash(id)],
        }
    }));
    HeadsStatement::sign(&by.key, s.community, s.signer, s.seq, s.prev, logs)
}

const LITTLE: usize = 30_000;
const MORE: usize = 1_000_000;

/// The server lies with two devices: one had the thief's message and the
/// removal at once, the other had the message first. An app starts with too
/// little room for the second one's long list and lets go of all that the
/// server said. Whatever it says from then on isn't taken. When it starts
/// with more room, it must not take the rest for all there was: it would say
/// "after", and everybody else says "before".
#[test]
fn what_went_at_a_start_is_still_gone_at_the_next() {
    let mut t = theft();
    let server = dup(&t.server);
    let second = dup(&t.others[0]);
    let on = t.adds(&second, t.before);
    let both = [t.removed, on];
    let tie = t.sign(&server, 1, None, (&both, true));
    let had = with_logs(&t.sign(&second, 1, None, (&[on], true)), &second, 300);
    let then = with_logs(&t.sign(&second, 2, Some(&had), (&both, true)), &second, 300);

    let mut disk = Disk::default();
    let mut app = starts(&t, &disk, MORE);
    app.add_statement(tie.clone());
    app.add_statement(had.clone());
    disk.write(&mut app);
    let mut app = starts(&t, &disk, LITTLE);
    assert!(app.takes_nothing_of(&server.id));
    app.add_statement(then.clone());
    disk.write(&mut app);
    let app = starts(&t, &disk, MORE);

    let mut all = starts(&t, &Disk::default(), MORE);
    for s in [tie, had, then] {
        all.add_statement(s);
    }
    let side = |s: &CommunityStore| s.anchor_side(&t.removed, &t.msg).unwrap();
    assert_eq!(side(&all), Side::Before);
    assert_eq!(side(&app), Side::Undecided);
}

/// The other way round, and worse: the app believes the thief. One device of
/// the server had the message, another one builds on that and has the removal.
/// A start with little room lets go of both. Then a third device says that the
/// removal came without the message, which decides it for everybody else, and
/// this app doesn't take that in. With more room again it would only know the
/// first two.
#[test]
fn what_came_while_there_was_no_room_is_missed_at_the_next_start() {
    let mut t = theft();
    let server = dup(&t.server);
    let (second, third) = (dup(&t.others[0]), dup(&t.others[1]));
    let on = t.adds(&second, t.before);
    let on = t.adds(&third, on);
    let both = [t.removed, on];
    let had = t.sign(&server, 1, None, (&[on], true));
    let then = with_logs(
        &t.sign(&second, 1, Some(&had), (&both, false)),
        &second,
        300,
    );
    let without = t.sign(&third, 1, None, (&both, false));

    let mut disk = Disk::default();
    let mut app = starts(&t, &disk, MORE);
    app.add_statement(had.clone());
    app.add_statement(then.clone());
    disk.write(&mut app);
    let mut app = starts(&t, &disk, LITTLE);
    assert!(app.takes_nothing_of(&server.id));
    app.add_statement(without.clone());
    disk.write(&mut app);
    let app = starts(&t, &disk, MORE);

    let mut all = starts(&t, &Disk::default(), MORE);
    for s in [had, then, without] {
        all.add_statement(s);
    }
    let side = |s: &CommunityStore| s.anchor_side(&t.removed, &t.msg).unwrap();
    assert_eq!(side(&all), Side::After);
    assert_eq!(side(&app), Side::Undecided);
}

/// With an honest server. It had the removal first and says so, but the app
/// had no room for its long lists when it started, and didn't take that in.
/// At the next start there is room. Alice, an admin, works together with the
/// thief and says that the message came first. She must not be asked in the
/// server's place.
#[test]
fn nobody_speaks_in_place_of_a_server_whose_word_went_at_a_start() {
    let t = theft();
    let (server, alice) = (dup(&t.server), dup(&t.alice));
    let first = with_logs(
        &t.sign(&server, 1, None, (&[t.before], false)),
        &server,
        300,
    );
    let gone = t.sign(&server, 2, Some(&first), (&[t.removed], false));
    let gone = with_logs(&gone, &server, 300);

    let mut disk = Disk::default();
    let mut app = starts(&t, &disk, MORE);
    app.add_statement(first.clone());
    disk.write(&mut app);
    let mut app = starts(&t, &disk, LITTLE);
    app.add_statement(gone.clone());
    disk.write(&mut app);
    let mut app = starts(&t, &disk, MORE);
    let a1 = t.sign(&alice, 1, None, (&[t.before], true));
    let a2 = t.sign(&alice, 2, Some(&a1), (&[t.removed], true));
    let mut all = starts(&t, &Disk::default(), MORE);
    for s in [&first, &gone, &a1, &a2] {
        all.add_statement(s.clone());
    }
    for s in [a1, a2] {
        app.add_statement(s);
    }
    let side = |s: &CommunityStore| s.anchor_side(&t.removed, &t.msg).unwrap();
    assert_eq!(side(&all), Side::After);
    assert_eq!(side(&app), Side::Undecided);
}

/// It leaves numbers free and uses one later, with the same heads as the
/// statement that covered the removal.
#[test]
fn a_free_number_is_no_use() {
    for start_again in [false, true] {
        let mut t = theft();
        let server = dup(&t.server);
        let (first, gone) = ([t.before], [t.removed]);
        let s1 = t.states(&server, 1, None, (&first, false));
        t.states(&server, 9, Some(&s1), (&gone, false));
        t.nobody_is_fooled("before");
        let prev = (!start_again).then_some(&s1);
        t.states(&server, 5, prev, (&gone, false));
        t.nobody_is_fooled("after");
        // Nor with one from before the removal in front of it.
        let s4 = t.states(&server, 4, prev, (&first, true));
        t.states(&server, 5, Some(&s4), (&gone, true));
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
        let s1 = t.states(&server, 1, None, (&first, false));
        let s2 = t.states(&server, 2, Some(&s1), (&gone, false));
        t.states(&server, 3, Some(&s2), (&gone, false));
        assert_eq!(t.side(), Side::After);
        t.states(&server, seq, on.map(|_| &s1), (&gone, true));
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
    let s1 = t.states(&server, 1, None, (&first, true));
    t.states(&server, 3, Some(&s1), (&gone, true));
    t.nobody_is_fooled("3 after 1");
    let bad = t.sign(&server, 2, None, (&gone, true));
    assert_eq!(t.w.store.add_statement(bad), StatementAdded::Bad);
    let bad = t.sign(&server, 0, None, (&gone, true));
    assert_eq!(t.w.store.add_statement(bad), StatementAdded::Bad);
}

/// Only the first statement of a device builds on another device's. With a
/// later number there would be free ones below it, for something that is
/// slipped in: so it tells nobody anything, not even "after".
#[test]
fn only_the_first_statement_builds_on_another_devices() {
    let mut t = theft();
    let (server, new) = (dup(&t.server), dup(&t.others[0]));
    let added = t.adds(&new, t.before);
    let gone = [t.removed, added];
    let s1 = t.states(&server, 1, None, (&[added], false));
    t.states(&new, 7, Some(&s1), (&gone, false));
    assert_eq!(t.side(), Side::Undecided);
    let s2 = t.states(&server, 2, Some(&s1), (&[added], true));
    t.states(&new, 3, Some(&s2), (&gone, false));
    t.nobody_is_fooled("slipped in below");
}

/// Its new device says that it had the message before the removal. Its first
/// one has said otherwise.
#[test]
fn a_new_device_cant_overrule_the_first_one() {
    for n in 0..2 {
        for knows in [None, Some(1), Some(2)] {
            let mut t = theft();
            let (server, new) = (dup(&t.server), dup(&t.others[n]));
            let (first, gone) = ([t.before], [t.removed]);
            let s1 = t.states(&server, 1, None, (&first, false));
            let s2 = t.states(&server, 2, Some(&s1), (&gone, false));
            let added = t.adds(&new, t.removed);
            let on = knows.map(|n| if n == 1 { &s1 } else { &s2 });
            // At once, or with one before the removal in front of it.
            let mut u = t.w.store.clone();
            t.states(&new, 1, on, (&[added], true));
            t.nobody_is_fooled(&format!("device {n}, on {knows:?}"));
            assert_eq!(t.forks(), 0);
            std::mem::swap(&mut u, &mut t.w.store);
            let b = t.states(&new, 1, on, (&first, true));
            t.states(&new, 2, Some(&b), (&[added], true));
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
        let s1 = t.states(&server, 1, None, (&first, false));
        t.states(&server, 2, Some(&s1), (&gone, false));
        let b = t.states(&new, 1, None, (&[added], true));
        t.states(&new, 2, Some(&b), (&both, true));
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
            let s1 = t.states(&server, 1, None, (&first, false));
            let added = t.adds(&new, t.removed);
            t.states(&new, 1, knows.then_some(&s1), (&[added], false));
            assert_eq!(t.side(), Side::After);
            let s2 = t.states(&server, 2, Some(&s1), (&first, true));
            t.states(&server, 3, Some(&s2), (&[added], true));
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
        let s1 = t.states(&server, 1, None, (&first, false));
        t.states(&server, 2, Some(&s1), (&gone, false));
        let added = t.adds(&new, t.before);
        let both = [t.removed, added];
        let b = t.states(&new, 1, Some(&s1), (&[added], true));
        t.states(&new, 2, Some(&b), (&both, true));
        t.states(&server, 2, Some(&s1), (&first, false));
        assert_eq!(t.forks(), 1);
        t.nobody_is_fooled(&format!("device {n}"));
        // The owner's app decides then, as for any server that lies.
        let owner = dup(&t.owner);
        let o1 = t.states(&owner, 1, None, (&first, false));
        t.states(&owner, 2, Some(&o1), (&gone, false));
        assert_eq!(t.side(), Side::After);
    }
    // The other way round: the first rests, the new one says no, and forks.
    let mut t = theft();
    let (server, new) = (dup(&t.server), dup(&t.others[0]));
    let first = [t.before];
    let s1 = t.states(&server, 1, None, (&first, false));
    let added = t.adds(&new, t.removed);
    for said in [false, true] {
        t.states(&new, 1, Some(&s1), (&[added], said));
    }
    assert_eq!(t.forks(), 1);
    let s2 = t.states(&server, 2, Some(&s1), (&first, true));
    t.states(&server, 3, Some(&s2), (&[added], true));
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
            let s1 = t.sign(&server, 1, None, (&first, had));
            let s2 = t.sign(&server, 2, Some(&s1), (&gone, true));
            let added = t.adds(&new, t.removed);
            let b1 = t.sign(&new, 1, Some(&s2), (&[added], true));
            let b2 = t.sign(&new, 2, Some(&b1), (&[added], true));
            for order in [[0, 1, 2, 3], [3, 2, 1, 0], [2, 0, 3, 1]] {
                let mut u = t.w.store.clone();
                for s in order.map(|n| [&s1, &s2, &b1, &b2][n]) {
                    u.add_statement(s.clone());
                }
                std::mem::swap(&mut u, &mut t.w.store);
                let when = format!("device {n}, had {had}, {order:?}");
                let side = if had { Side::Before } else { Side::After };
                assert_eq!(t.side(), side, "{when}");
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
        let s1 = t.states(&server, 1, None, (&first, false));
        // The message came, the copy is older, and the removal came after.
        let s2 = t.sign(&server, 2, Some(&s1), (&first, true));
        let s3 = t.sign(&server, 3, Some(&s2), (&gone, true));
        let added = t.adds(&new, t.removed);
        // It has the message back when it starts.
        let b1 = t.states(&new, 1, Some(&s1), (&[added], true));
        t.states(&new, 2, Some(&b1), (&[added], true));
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
    let s1 = t.states(&server, 1, None, (&first, true));
    let s2 = t.states(&server, 2, Some(&s1), (&gone, true));
    let added = t.adds(&new, t.removed);
    t.states(&new, 1, Some(&s2), (&[added], false));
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
    let s1 = t.states(&server, 1, None, (&first, false));
    let s2 = t.states(&server, 2, Some(&s1), (&first, true));
    t.states(&new, 1, Some(&s2), (&[added], true));
    t.states(&server, 3, Some(&s2), (&first, true));
    let kept = t.w.store.statement_ids();
    assert!(kept.contains(&s2.id()));
    assert_eq!(kept, t.w.store.open_statement_ids(), "everybody is told");
    assert_eq!(t.side(), Side::Before);
}

/// One device says "before", and of another only the second half is here.
/// Nothing is accepted that would be taken back a moment later.
#[test]
fn half_a_word_is_waited_for() {
    for n in 0..2 {
        let mut t = theft();
        let (server, new) = (dup(&t.server), dup(&t.others[n]));
        let (first, gone) = ([t.before], [t.removed]);
        let added = t.adds(&new, t.before);
        let both = [t.removed, added];
        let s1 = t.states(&server, 1, None, (&first, true));
        t.states(&server, 2, Some(&s1), (&gone, true));
        assert_eq!(t.side(), Side::Before);
        let b1 = t.sign(&new, 1, None, (&[added], false));
        t.states(&new, 2, Some(&b1), (&both, false));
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

/// The heads of three logs: the membership log, the channel with the thief's
/// message, and a log that nobody has.
fn lists(t: &Theft, heads: &[EntryId], with_msg: bool, z: Option<Hash>) -> Vec<LogHeads> {
    let mut logs = vec![(t.w.community, heads.to_vec())];
    logs.extend(with_msg.then(|| (t.ch, vec![t.msg])));
    logs.extend(z.map(|z| (Hash([200; 32]), vec![z])));
    let row = |(log, heads)| LogHeads { log, heads };
    logs.into_iter().map(row).collect()
}

/// It takes back what it had listed, and hides that behind an entry of some
/// other log that never comes.
#[test]
fn what_is_missing_elsewhere_hides_no_fork() {
    let mut t = theft();
    let server = dup(&t.server);
    let c = t.w.community;
    let next = |seq, prev, logs| HeadsStatement::sign(&server.key, c, server.id, seq, prev, logs);
    let z = |n| Some(Hash([n; 32]));
    let s1 = next(1, None, lists(&t, &[t.before], false, None));
    let b = next(8, z(7), lists(&t, &[t.before], false, z(1)));
    let a = next(9, Some(b.id()), lists(&t, &[t.removed], false, z(1)));
    for s in [&s1, &b, &a] {
        t.w.store.add_statement(s.clone());
    }
    assert_eq!(t.side(), Side::After);
    let p = next(2, Some(s1.id()), lists(&t, &[t.before], true, z(2)));
    let x = next(3, Some(p.id()), lists(&t, &[t.removed], true, z(2)));
    t.w.store.add_statement(p);
    t.w.store.add_statement(x);
    t.nobody_is_fooled("a head is missing elsewhere");
    assert_eq!(t.forks(), 1);
}

/// It keeps everybody waiting for hundreds of entries, so that nobody looks
/// at the two statements that show the fork.
#[test]
fn a_crowd_hides_no_fork() {
    let mut t = theft();
    let server = dup(&t.server);
    let c = t.w.community;
    let next = |seq, prev: &HeadsStatement, logs| {
        HeadsStatement::sign(&server.key, c, server.id, seq, Some(prev.id()), logs)
    };
    let first = lists(&t, &[t.before], false, None);
    let s1 = HeadsStatement::sign(&server.key, c, server.id, 1, None, first.clone());
    let far = HeadsStatement::sign(&server.key, c, server.id, 7, Some(s1.id()), first.clone());
    let b = next(8, &far, first);
    let a = next(9, &b, lists(&t, &[t.removed], false, None));
    let mut all = vec![s1.clone(), b, a.clone()];
    let mut last = a;
    for n in 10..267_u64 {
        let mut z = [3; 32];
        z[..8].copy_from_slice(&n.to_be_bytes());
        last = next(n, &last, lists(&t, &[t.removed], false, Some(Hash(z))));
        all.push(last.clone());
    }
    let lowest = all.iter().map(HeadsStatement::id).min().unwrap();
    for s in all {
        t.w.store.add_statement(s);
    }
    assert_eq!(t.side(), Side::After);
    // One more log that nobody has, until the ID sorts first.
    let low = |seq, prev: &HeadsStatement, heads: &[EntryId]| {
        (0..100_000_u32)
            .map(|n| {
                let mut z = [4; 32];
                z[..4].copy_from_slice(&n.to_be_bytes());
                next(seq, prev, lists(&t, heads, true, Some(Hash(z))))
            })
            .find(|s| s.id() < lowest)
            .unwrap()
    };
    let p = low(2, &s1, &[t.before]);
    let x = low(3, &p, &[t.removed]);
    t.w.store.add_statement(p);
    t.w.store.add_statement(x);
    t.nobody_is_fooled("in a crowd");
    assert_eq!(t.forks(), 1);
}

/// The first missing entry never comes, and the one that shows the fork
/// does.
#[test]
fn a_fork_shows_with_whatever_entry_comes_first() {
    let mut t = theft();
    let server = dup(&t.server);
    let c = t.w.community;
    let carol = dup(&t.carol);
    let text = |s: &str| {
        Body::Message(Message {
            text: s.into(),
            ..Message::default()
        })
    };
    let (key, id, ch, on) = (&carol.key, carol.id, t.ch, [t.before]);
    let one = t.w.sign(key, id, ch, &text("one"), &[], &on, None, None);
    let two = t.w.sign(key, id, ch, &text("two"), &[], &on, None, None);
    let mut seq = 0;
    let mut said = |head: EntryId, z: Hash, prev: Option<Hash>| {
        let logs = [(c, t.before), (ch, head), (Hash::ZERO, z)];
        let logs = logs.map(|(log, h)| LogHeads {
            log,
            heads: vec![h],
        });
        seq += 1;
        HeadsStatement::sign(&server.key, c, server.id, seq, prev, logs.to_vec())
    };
    let s1 = said(one.id(), Hash([5; 32]), None);
    let s2 = said(two.id(), Hash([6; 32]), Some(s1.id()));
    t.w.store.add_statement(s1);
    t.w.store.add_statement(s2.clone());
    assert_eq!(t.forks(), 0);
    // It makes everybody wait for hundreds of others, too.
    let mut last = s2;
    for n in 0..600_u16 {
        let mut z = [0xff; 32];
        z[30..].copy_from_slice(&n.to_be_bytes());
        last = said(two.id(), Hash(z), Some(last.id()));
        t.w.store.add_statement(last.clone());
    }
    t.w.deliver(&two);
    assert_eq!(t.forks(), 1);
}

/// It takes the device that had said "after" out of its own history, with a
/// removal of whoever added that one that it dates back. Then only what
/// another device says is left.
#[test]
fn a_device_that_never_was_keeps_its_word() {
    for fork in [false, true] {
        let mut t = theft();
        let (server, two, one) = (dup(&t.server), dup(&t.others[0]), dup(&t.others[1]));
        let has_two = t.adds(&two, t.before);
        let has_one = t.adds(&one, has_two);
        let a1 = t.states(&one, 1, None, (&[has_one], false));
        t.states(&one, 2, Some(&a1), (&[t.removed, has_one], false));
        assert_eq!(t.side(), Side::After);
        if fork {
            // Its own lie silences it, unless the device was gone by then.
            t.states(&one, 2, Some(&a1), (&[has_one], false));
        }
        let b1 = t.states(&two, 1, None, (&[has_two], true));
        t.states(&two, 2, Some(&b1), (&[t.removed, has_two], true));
        t.nobody_is_fooled("before");
        t.w.remove_device(&two, &server, &[has_two]);
        t.nobody_is_fooled(&format!("dated back, fork {fork}"));
    }
}

/// The statement that says "after" also lists something that nobody has yet:
/// the removal of the device that signs it. Once that comes out, the
/// statement counts for nothing.
#[test]
fn no_statement_takes_itself_back_later() {
    let mut t = theft();
    let (server, two, one) = (dup(&t.server), dup(&t.others[0]), dup(&t.others[1]));
    let has_two = t.adds(&two, t.before);
    let has_one = t.adds(&one, has_two);
    let c = t.w.community;
    let gone = Body::DeviceRemove(DeviceChange {
        device: one.key.public(),
    });
    let on = [has_one];
    let gone =
        t.w.sign(&server.key, server.id, c, &gone, &on, &[], None, None);
    // Something else came beside it, so that both are heads.
    let owner = dup(&t.owner);
    let more = t.w.channel(&owner, "more", &[has_one]);
    let a1 = t.states(&one, 1, None, (&[has_one], false));
    t.states(&one, 2, Some(&a1), (&[t.removed, more, gone.id()], false));
    let said = t.side();
    let b1 = t.states(&two, 1, None, (&[has_two], true));
    t.states(&two, 2, Some(&b1), (&[t.removed, has_two], true));
    let kept: Vec<HeadsStatement> = t.w.store.statements().cloned().collect();
    t.w.deliver(&gone);
    assert_eq!(t.forks(), 0);
    assert!(said != Side::After || t.side() != Side::Before);
    // Whoever has the entry first doesn't even take it, and comes to the
    // same.
    let mut other = deliver_in_order(&t.w.entries[0], &t.w.entries);
    for s in kept {
        other.add_statement(s);
    }
    assert_eq!(other.anchor_side(&t.removed, &t.msg), Some(t.side()));
}

/// A server that was put back gets its own last statement, which names an
/// entry that it lacks. That one says nothing yet, but it is what the server
/// signed: it still knows that after a start, and it counts once the entry
/// is there.
#[test]
fn what_is_set_aside_is_kept() {
    let mut t = theft();
    let server = dup(&t.server);
    t.w.store.signs_with(server.key.public());
    let s1 = t.states(&server, 1, None, (&[t.before], false));
    let (owner, c, on) = (dup(&t.owner), t.w.community, [t.removed]);
    let body = Body::ProfileSet(ProfileSet {
        name: "Olivia".into(),
        avatar: None,
    });
    let late =
        t.w.sign(&owner.key, owner.id, c, &body, &on, &[], None, None);
    let s2 = t.states(&server, 2, Some(&s1), (&[late.id()], false));
    assert_eq!(t.side(), Side::Undecided);
    let kept = t.w.store.statements();
    let kept = kept.map(|s| StatementDelta::new(s, None)).collect();
    let mut again = deliver_in_order(&t.w.entries[0], &t.w.entries);
    again.signs_with(server.key.public());
    assert!(again.restore_statements(kept));
    let last = again.latest_statement_of(&server.key.public());
    assert_eq!(last.map(HeadsStatement::id), Some(s2.id()));
    again.insert(late.bytes()).unwrap();
    assert_eq!(again.anchor_side(&t.removed, &t.msg), Some(Side::After));
}

/// The device that had said "after" was added by one that the server takes
/// out of its history later. That it was a device by then stays true.
#[test]
fn a_device_isnt_gone_because_of_what_comes_later() {
    let mut t = theft();
    let (server, two, one) = (dup(&t.server), dup(&t.others[0]), dup(&t.others[1]));
    let has_two = t.adds(&two, t.before);
    let has_one = t.w.add_device(&two, &one, &[has_two]);
    let carol = dup(&t.carol);
    let tablet = carol.device(32);
    let has = t.w.add_device(&carol, &tablet, &[has_one, t.removed]);
    t.msg = t.w.say(&tablet, t.ch, "send more", &[], &[has]);
    t.removed = t.w.remove_device(&carol, &tablet, &[has]);
    let a1 = t.states(&one, 1, None, (&[has], false));
    t.states(&one, 2, Some(&a1), (&[t.removed], false));
    assert_eq!(t.side(), Side::After);
    let b1 = t.states(&server, 1, None, (&[has], true));
    t.states(&server, 2, Some(&b1), (&[t.removed], true));
    t.nobody_is_fooled("before");
    t.w.remove_device(&server, &two, &[has_two]);
    assert_eq!(t.side(), Side::After);
}

/// Whoever has the old machine names something that nobody has. Nobody waits
/// for that at what comes after the removal of the old device.
#[test]
fn a_device_that_was_taken_away_leaves_nothing_open() {
    let mut t = theft();
    let (server, new) = (dup(&t.server), dup(&t.others[1]));
    let s1 = t.states(&server, 1, None, (&[t.before], false));
    let added = t.adds(&new, t.removed);
    let retired = t.w.remove_device(&new, &server, &[added]);
    let carol = dup(&t.carol);
    let tablet = carol.device(32);
    let has = t.w.add_device(&carol, &tablet, &[retired]);
    t.msg = t.w.say(&tablet, t.ch, "real", &[], &[has]);
    t.removed = t.w.remove_device(&carol, &tablet, &[has]);
    let b1 = t.states(&new, 1, Some(&s1), (&[has], true));
    t.states(&new, 2, Some(&b1), (&[t.removed], true));
    assert_eq!(t.side(), Side::Before);
    let made_up = Hash([77; 32]);
    t.states(&server, 2, Some(&s1), (&[added, made_up], false));
    assert_eq!(t.side(), Side::Before);
}

/// The old device forks after the new one built on it. What the new one says
/// stays, whatever arrives first.
#[test]
fn a_fork_of_the_old_device_leaves_what_the_new_one_builds_on() {
    let mut t = theft();
    let (server, new) = (dup(&t.server), dup(&t.others[1]));
    let added = t.adds(&new, t.before);
    let beside = [t.removed, added];
    let retired = t.w.remove_device(&new, &server, &[added]);
    let carol = dup(&t.carol);
    let tablet = carol.device(32);
    let has = t.w.add_device(&carol, &tablet, &[retired]);
    t.msg = t.w.say(&tablet, t.ch, "real", &[], &[has]);
    t.removed = t.w.remove_device(&carol, &tablet, &[has]);
    let s1 = t.sign(&server, 1, None, (&[added], true));
    let b1 = t.sign(&new, 1, Some(&s1), (&[t.removed], true));
    // (Neither contradicts the first one, which so isn't evidence.)
    let two = [(&beside[..], true), (&beside[1..], true)];
    let two = two.map(|lists| t.sign(&server, 2, Some(&s1), lists));
    let all = [s1, b1, two[0].clone(), two[1].clone()];
    let empty = t.w.store.clone();
    for order in [[0, 1, 2, 3], [2, 3, 1, 0], [2, 3, 0, 1], [1, 2, 3, 0]] {
        t.w.store = empty.clone();
        for (at, n) in order.into_iter().enumerate() {
            t.w.store.add_statement(all[n].clone());
            if (at, order) == (3, [0, 1, 2, 3]) {
                assert_eq!(t.side(), Side::Before, "it was here already");
            }
        }
        // Somebody tells it again what they have.
        for s in &all {
            t.w.store.add_statement(s.clone());
        }
        assert_eq!(t.forks(), 1, "{order:?}");
        assert_eq!(t.side(), Side::Before, "{order:?}");
    }
}

/// A server that contradicts itself, once, loses its word on old removals
/// too. The owner's app then states all at once, and so can't say what came
/// first. Nobody says that the message came late: it waits.
#[test]
fn a_fork_makes_nobodys_old_messages_wrong() {
    let mut t = theft();
    let (server, owner) = (dup(&t.server), dup(&t.owner));
    let s1 = t.states(&server, 1, None, (&[t.before], true));
    let s2 = t.states(&server, 2, Some(&s1), (&[t.removed], true));
    assert_eq!(t.w.status(&t.msg), EntryStatus::Valid);
    t.states(&server, 3, Some(&s2), (&[t.before], true));
    assert_eq!(t.forks(), 1);
    t.states(&owner, 1, None, (&[t.removed], true));
    assert_eq!(t.w.status(&t.msg), EntryStatus::Pending);
    // A liar among those who are asked later changes nothing: the first one
    // had said that both came at once.
    let mut t = theft();
    t.states(&server, 1, None, (&[t.removed], true));
    assert_eq!(t.side(), Side::After);
    for heads in [t.before, t.removed] {
        t.states(&owner, 1, None, (&[heads], false));
    }
    assert_eq!(t.forks(), 1);
    assert_eq!(t.side(), Side::After);
}

/// Whoever has the old machine can make its word worthless, until the old
/// device is taken away. After that, no longer.
#[test]
fn a_device_that_was_taken_away_silences_nobody() {
    let mut t = theft();
    let (server, new) = (dup(&t.server), dup(&t.others[1]));
    let s1 = t.states(&server, 1, None, (&[t.before], false));
    let added = t.adds(&new, t.removed);
    let b1 = t.states(&new, 1, Some(&s1), (&[added], false));
    let retired = t.w.remove_device(&new, &server, &[added]);
    let b2 = t.states(&new, 2, Some(&b1), (&[retired], false));
    // A second phone, removed after that.
    let carol = dup(&t.carol);
    let tablet = carol.device(32);
    let has = t.w.add_device(&carol, &tablet, &[retired]);
    let b3 = t.states(&new, 3, Some(&b2), (&[has], false));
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
    t.states(&server, 1, None, (&[t.removed], false));
    assert_eq!(t.forks(), 1);
    assert_eq!(t.w.store.anchor_side(&gone, &msg), Some(Side::Before));
    // What was put out before that has lost its word.
    t.nobody_is_fooled("before it was taken away");
}

/// The server's word on the removal also names a removal of its own device,
/// and nobody is given that one. When it comes out, the word is gone, and
/// another device of the server says the opposite.
#[test]
fn a_removal_kept_back_takes_nothing_back() {
    for n in 0..2 {
        let mut t = theft();
        let (server, new) = (dup(&t.server), dup(&t.others[n]));
        let added = t.adds(&new, t.before);
        let body = Body::DeviceRemove(DeviceChange {
            device: server.key.public(),
        });
        let (c, on) = (t.w.community, [added]);
        let secret = t.w.sign(&new.key, new.id, c, &body, &on, &[], None, None);
        let mut both = [t.removed, secret.id()];
        both.sort_unstable();
        t.states(&server, 1, None, (&both, false));
        let first = t.side();
        // Weeks later.
        t.w.deliver(&secret);
        let b = t.states(&new, 1, None, (&[added], true));
        t.states(&new, 2, Some(&b), (&both, true));
        assert_eq!(t.forks(), 0);
        assert!(first != Side::After || t.side() != Side::Before);
    }
}

/// A device of the server was out when the tablet was removed, and a
/// recovery brought it back. It says "after" and contradicts itself, and as
/// it was out at that time, that harms nobody else: then its "after" can't
/// have counted either.
#[test]
fn a_device_that_came_back_takes_nothing_back() {
    let mut t = theft();
    let (server, new) = (dup(&t.server), dup(&t.others[1]));
    let c = t.w.community;
    let added = t.adds(&new, t.removed);
    let retired = t.w.remove_device(&new, &server, &[added]);
    let carol = dup(&t.carol);
    let tablet = carol.device(32);
    let has = t.w.add_device(&carol, &tablet, &[retired]);
    t.removed = t.w.remove_device(&carol, &tablet, &[has]);
    let body = Body::IdentityRecover(IdentityRecover {
        next: key(253).public(),
        devices: Some(vec![server.key.public(), new.key.public()]),
    });
    let (code, on) = (key(254), [t.removed]);
    let back = t.w.sign(&code, server.id, c, &body, &on, &[], None, None);
    let back = t.w.deliver(&back);
    t.states(&server, 1, None, (&[back], false));
    // Written after that, by the thief of the tablet.
    t.msg = t.w.say(&tablet, t.ch, "as if before", &[], &[has]);
    let first = t.side();
    // (Before the recovery it was out, so this one has to list that too.)
    t.states(&server, 1, None, (&[back], true));
    assert_eq!(t.forks(), 1);
    let b1 = t.states(&new, 1, None, (&[has], true));
    t.states(&new, 2, Some(&b1), (&[back], true));
    assert!(first != Side::After || t.side() != Side::Before);
}

/// The server had said "after" in statements that are long, as only a
/// server's may be. Then it is replaced, and everybody starts again. It
/// doesn't get its word back by sending others with the same numbers.
#[test]
fn a_replaced_server_doesnt_get_its_word_back_with_a_start() {
    let mut t = theft();
    let (server, owner, c) = (dup(&t.server), dup(&t.owner), t.w.community);
    let junk = |n: u32| {
        let mut h = [9; 32];
        h[..4].copy_from_slice(&n.to_be_bytes());
        LogHeads {
            log: Hash(h),
            heads: vec![Hash(h)],
        }
    };
    let s1 = t.states(&server, 1, None, (&[t.before], false));
    let mut prev = s1.id();
    for (seq, head) in [(2, t.before), (3, t.removed)] {
        let mut logs: Vec<LogHeads> = (0..1_001).map(junk).collect();
        logs.push(LogHeads {
            log: c,
            heads: vec![head],
        });
        let s = HeadsStatement::sign(&server.key, c, server.id, seq, Some(prev), logs);
        prev = s.id();
        t.w.store.add_statement(s);
    }
    assert_eq!(t.side(), Side::After);
    let other = t.w.identity(95, &[t.removed]);
    let joined = t.w.add(&owner, &other, &[other.id]);
    let servers = vec![other.id];
    let list = Body::ServerList(ServerList { servers });
    t.w.mem(&owner, list, &[joined]);
    let kept = t.w.store.statements();
    let kept = kept.map(|s| StatementDelta::new(s, None)).collect();
    t.w.store = deliver_in_order(&t.w.entries[0], &t.w.entries);
    t.w.store.restore_statements(kept);
    assert_eq!(t.side(), Side::After, "everything it said was taken again");
    let p = t.states(&server, 2, Some(&s1), (&[t.before], true));
    t.states(&server, 3, Some(&p), (&[t.removed], true));
    t.nobody_is_fooled("after a start");
}

/// Something on the disk is refused at a start, because an earlier build took
/// longer lists. The signer can't put something else in its place.
#[test]
fn what_is_refused_at_a_start_isnt_replaced() {
    let mut t = theft();
    let (owner, c) = (dup(&t.owner), t.w.community);
    let row = |log, head| LogHeads {
        log,
        heads: vec![head],
    };
    let s1 = t.sign(&owner, 1, None, (&[t.before], false));
    let mut logs: Vec<LogHeads> = (0..1_001_u32)
        .map(|n| {
            let mut h = [9; 32];
            h[..4].copy_from_slice(&n.to_be_bytes());
            row(Hash(h), Hash(h))
        })
        .collect();
    logs.push(row(c, t.removed));
    let s2 = HeadsStatement::sign(&owner.key, c, owner.id, 2, Some(s1.id()), logs);
    let kept = [&s1, &s2].map(|s| StatementDelta::new(s, None)).to_vec();
    assert!(!t.w.store.restore_statements(kept));
    assert_eq!(t.side(), Side::Undecided);
    t.states(&owner, 2, Some(&s1), (&[t.removed], true));
    assert_eq!(t.side(), Side::Undecided);
}

/// A new device builds on the last statement that says something. One of the
/// old device that names what nobody has never will.
#[test]
fn a_new_device_builds_on_nothing_that_never_counts() {
    let mut t = theft();
    let (server, new) = (dup(&t.server), dup(&t.others[0]));
    let added = t.adds(&new, t.removed);
    let s1 = t.states(&server, 1, None, (&[added], false));
    t.states(&server, 2, Some(&s1), (&[Hash([77; 32])], false));
    let before = t.w.store.statement_before(&server.id, &new.key.public());
    assert_eq!(before.map(HeadsStatement::id), Some(s1.id()));
}

/// Whether a statement is taken depends on what it lists, and not on when it
/// came: two apps with the same entries and statements say the same. Here
/// one of a device that wasn't one yet by the statement's own heads, then an
/// honest one, and one that names what comes later.
#[test]
fn the_order_of_arrival_makes_no_difference() {
    for case in 0..3 {
        let mut t = theft();
        let (server, new) = (dup(&t.server), dup(&t.others[1]));
        let added = t.adds(&new, t.before);
        let both = [t.removed, added];
        let first = if case == 0 { t.before } else { added };
        let s1 = t.sign(&new, 1, None, (&[first], true));
        let s2 = t.sign(&new, 2, Some(&s1), (&both, true));
        let mut said = vec![s1, s2.clone()];
        let last = t.w.remove_device(&server, &new, &[added]);
        if case == 2 {
            said.push(t.sign(&new, 2, Some(&said[0]), (&[last], false)));
            said.push(t.sign(&new, 3, Some(&s2), (&[last, t.removed], false)));
        }
        let all = t.w.entries.clone();
        let sides = (0..=all.len()).filter_map(|n| {
            // The statements come after `n` entries.
            let mut store = CommunityStore::new(all[0].bytes()).unwrap();
            for (at, e) in all.iter().enumerate() {
                if at == n.max(1) {
                    for s in &said {
                        store.add_statement(s.clone());
                    }
                }
                if at > 0 {
                    store.insert(e.bytes()).unwrap();
                }
            }
            // Once more, now that everything is there.
            for s in &said {
                store.add_statement(s.clone());
            }
            let forks = store.statement_forks().len();
            Some((store.anchor_side(&t.removed, &t.msg)?, forks))
        });
        let sides: Vec<_> = sides.collect();
        let honest = if case == 0 {
            Side::Undecided
        } else {
            Side::Before
        };
        assert_eq!(sides, vec![(honest, 0); all.len() + 1], "case {case}");
    }
}
