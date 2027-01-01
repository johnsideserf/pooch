//! The server's side: nobody uses up the room of others, nothing goes out
//! before the word of a removal, and what it lets go of is counted.

use super::desk::Desk;
use super::findings::{a_desk, some_people, were, who};
use super::*;
use crate::host::HostEvent;

fn drop_n(d: &mut Desk, from: PublicKey, to: PublicKey, n: u32) -> MailMsg {
    let mut envelope = vec![7; SIZES[0]];
    envelope[..4].copy_from_slice(&n.to_be_bytes());
    envelope[4..36].copy_from_slice(&to.0);
    let id = hash_blake3(&envelope);
    d.handle(who(from), MailMsg::Drop { to, envelope }).unwrap();
    let out = d.drain().unwrap();
    let mut answers = out.into_iter().map(|(_, m)| m).filter(|m| match m {
        MailMsg::Dropped { id: i, .. } | MailMsg::NotTaken { id: i, .. } => *i == id,
        _ => false,
    });
    answers.next().unwrap()
}

fn taken(m: &MailMsg) -> bool {
    matches!(m, MailMsg::Dropped { .. })
}

fn change(
    d: &mut Desk,
    heads: &[EntryId],
    before: &[PublicKey],
    now: &[PublicKey],
) -> Result<(), crate::error::CoreError> {
    let people = desk::People {
        now: some_people(now),
        before: Some(some_people(before)),
        out: BTreeMap::new(),
    };
    d.community_is(heads, people)
}

/// Devices 3, 19 and 35 are of one person.
#[test]
fn a_laptop_in_a_drawer_doesnt_stop_the_tablet() {
    let dir = tempfile::tempdir().unwrap();
    let [phone, laptop, tablet] = [3, 19, 35].map(|n| PublicKey([n; 32]));
    let mut d = a_desk(dir.path(), &[phone, laptop, tablet]);
    d.limits.copies = 4 * SIZES[0];
    for n in 0..10 {
        assert_eq!(taken(&drop_n(&mut d, phone, laptop, n)), n < 4);
    }
    assert!(taken(&drop_n(&mut d, phone, tablet, 11)));
}

#[test]
fn laptops_in_drawers_stop_nobody_else() {
    let dir = tempfile::tempdir().unwrap();
    let all: Vec<PublicKey> = (1..10)
        .flat_map(|n| [n, n + 16])
        .map(|n| PublicKey([n; 32]))
        .collect();
    let mut d = a_desk(dir.path(), &all);
    d.limits.copies = 4 * SIZES[0];
    d.limits.all_copies = 9 * 4 * SIZES[0];
    d.handle(who(all[0]), MailMsg::Collect).unwrap();
    for p in all[..16].chunks(2) {
        for n in 0..4 {
            assert!(taken(&drop_n(&mut d, p[0], p[1], n)));
        }
    }
    for n in 0..3 {
        assert!(taken(&drop_n(&mut d, all[16], all[17], n)), "the ninth");
    }
}

/// Carl picks junk whose hash is low. In half of all sessions Alice's
/// letter comes among the first half all the same.
#[test]
fn junk_doesnt_go_first() {
    let dir = tempfile::tempdir().unwrap();
    let [carl, bob] = [3, 2].map(|n| PublicKey([n; 32]));
    let mut d = a_desk(dir.path(), &[carl, bob]);
    let mut all: Vec<(Hash, Vec<u8>)> = (0..400u32)
        .map(|n| {
            let mut e = vec![7; SIZES[0]];
            e[..4].copy_from_slice(&n.to_be_bytes());
            (hash_blake3(&e), e)
        })
        .collect();
    all.sort();
    let honest = all[200].0;
    all.truncate(201);
    for (_, envelope) in all {
        let to = bob;
        d.handle(who(carl), MailMsg::Drop { to, envelope }).unwrap();
    }
    d.drain().unwrap();
    let mut early = 0;
    for n in 0..60u8 {
        let from = desk::Who {
            peer: PeerId([100 + n; 32]),
            ..who(bob)
        };
        d.handle(from, MailMsg::Collect).unwrap();
        let order = d.order(&from.peer);
        assert_eq!(order.len(), 201);
        let at = order.iter().position(|id| *id == honest).unwrap();
        early += u32::from(at < 100);
    }
    assert!((10..50).contains(&early), "{early}");
}

/// Between the two removals the second device writes. The statement that
/// covers both can carry one root.
#[test]
fn what_comes_between_two_removals_isnt_lost() {
    let dir = tempfile::tempdir().unwrap();
    let [carl, bob, bob2, dana] = [3, 2, 18, 4].map(|n| PublicKey([n; 32]));
    let mut d = a_desk(dir.path(), &[carl, bob, bob2, dana]);
    assert!(taken(&drop_n(&mut d, bob2, dana, 1)));
    were(
        &mut d,
        &[Hash([8; 32])],
        &[carl, bob, bob2, dana],
        &[bob, bob2, dana],
    );
    let second = drop_n(&mut d, bob2, dana, 2);
    were(&mut d, &[Hash([7; 32])], &[bob, bob2, dana], &[bob, dana]);
    let waiting: Vec<Hash> = d.shelf().waits(&dana).copied().collect();
    for id in waiting {
        let (_, way) = d.shelf().get(&dana, &id).unwrap().unwrap();
        assert!(way.is_some(), "taken without a proof: {}", taken(&second));
    }
}

/// Until the server's statement has a removal, it takes nothing from
/// others: whoever it goes to may not know of the removal yet, and would
/// believe a letter of the removed device.
#[test]
fn nothing_is_taken_until_a_removal_is_stated() {
    let dir = tempfile::tempdir().unwrap();
    let [carl, bob, bob2, dana] = [3, 2, 18, 4].map(|n| PublicKey([n; 32]));
    let mut d = a_desk(dir.path(), &[carl, bob, bob2, dana]);
    were(
        &mut d,
        &[Hash([8; 32])],
        &[carl, bob, bob2, dana],
        &[carl, bob, dana],
    );
    assert!(!taken(&drop_n(&mut d, carl, dana, 1)));
    d.all_is_stated();
    assert!(taken(&drop_n(&mut d, carl, dana, 1)));
}

/// An app that is still catching up says nothing. It doesn't pay for what
/// it is sent again meanwhile.
#[test]
fn a_silent_device_doesnt_pay() {
    let dir = tempfile::tempdir().unwrap();
    let [carl, bob] = [3, 2].map(|n| PublicKey([n; 32]));
    let mut d = a_desk(dir.path(), &[carl, bob]);
    for n in 0..16 {
        assert!(taken(&drop_n(&mut d, carl, bob, n)));
    }
    d.limits.points = 20;
    d.handle(who(bob), MailMsg::Collect).unwrap();
    let mut came = 0;
    for _ in 0..210 {
        d.tick(1).unwrap();
        let out = d.drain().unwrap();
        let mail = out
            .iter()
            .filter(|(_, m)| matches!(m, MailMsg::Mail { .. }));
        came += mail.count();
    }
    assert_eq!(came, 32, "each twice");
    assert!(taken(&drop_n(&mut d, bob, carl, 99)));
}

/// The same with the whole server, when nothing waits and there is no tree:
/// it goes on only once its last statement has every removal.
#[test]
fn a_removal_is_stated_before_the_mailbox_goes_on() {
    let (_d, mut c) = pack(230);
    c.link_device("carl2", "carl").unwrap();
    c.settle(20_000).unwrap();
    let general = c.node("dana").unwrap().core.channel("general").unwrap();
    let mut closed = 0;
    for step in 0..240 {
        // Somebody writes all the time, so a statement was just signed when
        // the removal comes, and the next has to wait a moment.
        let core = &mut c.node("dana").unwrap().core;
        core.queue(general, draft(&format!("{step}"))).unwrap();
        for (n, who) in ["alice", "bob", "carl"].into_iter().enumerate() {
            if step == 20 + 60 * n {
                let gone = device(&c, &format!("{who}2"));
                let core = &mut c.node(who).unwrap().core;
                core.remove_device(&gone, OnPurpose::default()).unwrap();
            }
        }
        c.step().unwrap();
        if c.host.mail_is_unstated() {
            closed += 1;
            continue;
        }
        let store = c.host.store();
        let s = c.host.node().last_statement().unwrap();
        let said = s.heads_of(&store.community());
        assert_eq!(said, store.membership().heads(), "step {step}");
    }
    assert!((1..60).contains(&closed), "{closed}");
}

/// A friend hands a letter of the thief's over right after the removal,
/// while Alice is connected and doesn't know of it yet.
#[test]
fn nothing_new_goes_out_before_the_word_of_a_removal() {
    // After how many steps the server has the removal.
    let mut there = 0;
    for run in 0..5 {
        let (_d, mut c) = pack(208);
        let l = letter(&c, "bob", ["alice", "bob"], "send money");
        let (phone, old_key) = (device(&c, "bob2"), key(&c, "bob2"));
        let alice = device(&c, "alice");
        let sealed = seal_for(&c, "carl", &l.sign(&old_key, &SALT), &alice);
        let bob = c.identity("bob").unwrap();
        let core = &mut c.node("bob").unwrap().core;
        core.remove_device(&phone, OnPurpose::default()).unwrap();
        let gone = |c: &MemCommunity| c.host.store().membership().devices_of(&bob).len() == 1;
        if run == 0 {
            while !gone(&c) {
                steps(&mut c, 1);
                there += 1;
            }
            continue;
        }
        // The first time both come in one step, the removal first.
        steps(&mut c, there + run - 2);
        hand_over(&c, "carl", alice, sealed);
        steps(&mut c, 300);
        assert!(gone(&c));
        assert!(texts(&c, "alice", "bob").is_empty(), "run {run}");
    }
}

/// The server stops while it closes the mailbox of a removed device.
#[test]
fn a_crash_in_a_removal_forgets_no_count() {
    for stop in 0..3 {
        let dir = tempfile::tempdir().unwrap();
        let [carl, old, new] = [3, 34, 18].map(|n| PublicKey([n; 32]));
        let mut d = a_desk(dir.path(), &[carl, old]);
        for n in 0..2 {
            assert!(taken(&drop_n(&mut d, carl, old, n)));
        }
        let at = [Hash([8; 32])];
        d.stop_after = Some(stop);
        assert!(change(&mut d, &at, &[carl, old], &[carl, new]).is_err());
        drop(d);
        let mut d = Desk::open(dir.path()).unwrap();
        // It asks who was there at the heads that it noted.
        let before: &[PublicKey] = match d.was_at() {
            Some(h) if h == at => &[carl, new],
            _ => &[carl, old],
        };
        change(&mut d, &at, before, &[carl, new]).unwrap();
        let count = d.shelf().missed(&new).map_or(0, |m| m.1);
        assert!(count >= 2, "stopped after {stop}: {count}");
    }
}

/// An app of a later version has envelopes of another size.
#[test]
fn another_size_gets_an_answer() {
    let dir = tempfile::tempdir().unwrap();
    let [carl, bob] = [3, 2].map(|n| PublicKey([n; 32]));
    let mut d = a_desk(dir.path(), &[carl, bob]);
    let envelope = vec![1; 3000];
    let id = hash_blake3(&envelope);
    let m = MailMsg::Drop { to: bob, envelope };
    let read = MailMsg::decode(&m.encode()).unwrap();
    d.handle(who(carl), read).unwrap();
    let why = NotTaken::Size;
    let no = MailMsg::NotTaken { id, why };
    assert_eq!(d.drain().unwrap(), [(PeerId(carl.0), no)]);
    let later = NotTaken::Other(9);
    let m = MailMsg::NotTaken { id, why: later };
    assert_eq!(MailMsg::decode(&m.encode()), Ok(m));
}

/// Carl fills Bob's mailbox to find out how much of it was there before.
#[test]
fn how_much_fits_doesnt_say_how_much_was_there() {
    let [carl, bob, dana] = [3, 2, 4].map(|n| PublicKey([n; 32]));
    let fits = |there: u32| {
        let dir = tempfile::tempdir().unwrap();
        let mut d = a_desk(dir.path(), &[carl, bob, dana]);
        (d.limits.slots, d.limits.each) = (100, 10);
        for n in 0..there {
            assert!(taken(&drop_n(&mut d, dana, bob, n)));
        }
        let more = (1000..).take_while(|n| taken(&drop_n(&mut d, carl, bob, *n)));
        more.count()
    };
    let none: Vec<usize> = (0..12).map(|_| fits(0)).collect();
    let some: Vec<usize> = (0..12).map(|_| fits(10)).collect();
    assert!(none.iter().min() < some.iter().max(), "{none:?} {some:?}");
    assert!(none.iter().max() > none.iter().min());
}

// ---------------------------------------------------------------------
// The disk
// ---------------------------------------------------------------------

/// Who has been banned keeps little, whoever filled it.
#[test]
fn a_ban_empties_a_full_mailbox() {
    let dir = tempfile::tempdir().unwrap();
    let [carl, bob, bob2, dana] = [3, 2, 18, 4].map(|n| PublicKey([n; 32]));
    let mut d = a_desk(dir.path(), &[carl, bob, bob2, dana]);
    for n in 0..300 {
        assert!(taken(&drop_n(&mut d, carl, bob, n)));
        assert!(taken(&drop_n(&mut d, dana, bob2, n)));
    }
    let people = desk::People {
        now: some_people(&[carl, dana]),
        before: Some(some_people(&[carl, bob, bob2, dana])),
        out: some_people(&[bob, bob2]),
    };
    d.community_is(&[Hash([8; 32])], people).unwrap();
    for b in [bob, bob2] {
        assert_eq!(d.shelf().used_by(&b), 100, "200 for him");
        assert_eq!(d.shelf().missed(&b).unwrap().1, 200, "and he hears it");
    }
}

/// A full server makes the tree of a removal in pieces. Nothing stops
/// meanwhile, and what is fetched in between has its proof already.
#[test]
fn a_tree_is_made_in_pieces() {
    let dir = tempfile::tempdir().unwrap();
    let [carl, carl2, bob, dana] = [3, 19, 2, 4].map(|n| PublicKey([n; 32]));
    let mut d = a_desk(dir.path(), &[carl, carl2, bob, dana]);
    for n in 0..2600u32 {
        let mut e = vec![7; SIZES[0]];
        e[..4].copy_from_slice(&n.to_be_bytes());
        d.shelf().put(dana, hash_blake3(&e), &e).unwrap().unwrap();
    }
    assert!(taken(&drop_n(&mut d, carl, carl2, 5000)));
    d.shelf().sync();
    let now = [carl, carl2, dana];
    were(&mut d, &[Hash([8; 32])], &[carl, carl2, bob, dana], &now);
    assert!(d.is_building() && d.root().is_none());
    let ids: Vec<Hash> = d.shelf().waits(&dana).copied().collect();
    let early = d
        .shelf()
        .get(&dana, ids.last().unwrap())
        .unwrap()
        .unwrap()
        .1;
    let gone = *ids.last().unwrap();
    d.handle(who(dana), MailMsg::Got { ids: vec![gone] })
        .unwrap();
    // The server stops in between once: all anew, and still nothing lost.
    drop(d);
    let mut d = Desk::open(dir.path()).unwrap();
    assert_eq!(d.was_at(), Some(&[Hash([9; 32])][..]), "not yet noted");
    were(&mut d, &[Hash([8; 32])], &[carl, carl2, bob, dana], &now);
    let mut ticks = 0;
    while d.is_building() {
        assert!(d.is_unstated());
        // One more removal meanwhile.
        if ticks == 1 {
            were(&mut d, &[Hash([7; 32])], &now, &[carl, dana]);
        }
        d.tick(1).unwrap();
        ticks += 1;
    }
    assert_eq!(ticks, 2);
    let root = d.root().unwrap();
    assert_eq!(d.was_at(), Some(&[Hash([7; 32])][..]));
    for id in &ids[..ids.len() - 1] {
        let (_, way) = d.shelf().get(&dana, id).unwrap().unwrap();
        assert_eq!(way.unwrap().root(id), root);
    }
    assert!(early.is_some(), "it had one before it was written down");
}

/// The disk says that it couldn't write. What came isn't confirmed, and
/// isn't here either: the next "done" of the disk would say nothing of it.
#[test]
fn nothing_is_confirmed_after_a_failed_write() {
    let dir = tempfile::tempdir().unwrap();
    let [carl, bob] = [3, 2].map(|n| PublicKey([n; 32]));
    let mut d = a_desk(dir.path(), &[carl, bob]);
    assert!(taken(&drop_n(&mut d, carl, bob, 1)));
    let m = |n: u8| MailMsg::Drop {
        to: bob,
        envelope: vec![n; SIZES[1]],
    };
    d.handle(who(carl), m(9)).unwrap();
    d.shelf().sync_fails = true;
    assert_eq!(d.drain().unwrap(), []);
    assert_eq!(d.shelf().used_by(&bob), 1, "only the first");
    d.handle(who(carl), m(9)).unwrap();
    let out = d.drain().unwrap();
    assert!(matches!(out[..], [(_, MailMsg::Dropped { .. })]));
    d.shelf().sweep().unwrap();
    drop(d);
    let mut d = Desk::open(dir.path()).unwrap();
    assert_eq!(d.shelf().waits(&bob).count(), 2);
    assert_eq!(d.damage(), (false, 0));
}

/// A frame full of made-up IDs costs who sends it, and not the others.
#[test]
fn made_up_receipts_cost_points() {
    let dir = tempfile::tempdir().unwrap();
    let [carl, bob] = [3, 2].map(|n| PublicKey([n; 32]));
    let mut d = a_desk(dir.path(), &[carl, bob]);
    d.limits.points = 100;
    for n in 0..200u32 {
        let id = hash_blake3(&n.to_be_bytes());
        d.handle(who(carl), MailMsg::Got { ids: vec![id] }).unwrap();
    }
    assert!(!taken(&drop_n(&mut d, carl, bob, 1)));
    assert!(taken(&drop_n(&mut d, bob, carl, 1)));
    let named = d.take_floods().into_iter().collect::<Vec<_>>();
    assert_eq!(named, [who(carl).identity]);
}

// ---------------------------------------------------------------------
// The server as a whole
// ---------------------------------------------------------------------

fn told(c: &mut MemCommunity) -> Vec<HostEvent> {
    std::iter::from_fn(|| c.host.next_event()).collect()
}

/// The server stops right after a removal, before it is stated, and nothing
/// waits. It takes nothing after the start until it is.
#[test]
fn after_a_start_nothing_is_taken_before_the_last_word() {
    let (_d, mut c) = pack(410);
    assert!(!c.host.mail_is_unstated());
    c.restart_host().unwrap();
    assert!(c.host.mail_is_unstated());
    steps(&mut c, 3);
    assert!(!c.host.mail_is_unstated());
}

/// Only the mailbox's file is put back, to before a removal. The server
/// states the new root although nothing else is new.
#[test]
fn a_root_is_stated_in_a_quiet_community() {
    let (_d, mut c) = pack(411);
    c.link_device("carl2", "carl").unwrap();
    c.settle(20_000).unwrap();
    c.go_offline("bob").unwrap();
    say(&mut c, "alice", "bob", "psst");
    steps(&mut c, 60);
    let path = c.host_dir.join(shelf::FILE);
    let before = std::fs::read(&path).unwrap();
    let carl2 = device(&c, "carl2");
    let core = &mut c.node("carl").unwrap().core;
    core.remove_device(&carl2, OnPurpose::default()).unwrap();
    steps(&mut c, 300);
    // The first start has something else to say, and the root goes with it.
    let said = |c: &MemCommunity| {
        let s = c.host.last_statement().unwrap();
        (s.seq, s.logs.clone())
    };
    let mut all = Vec::new();
    for _ in 0..2 {
        c.restart_host().unwrap();
        steps(&mut c, 300);
        all.push(said(&c));
    }
    assert_eq!(all[0], all[1], "nothing else is new");
    let (seq, logs) = all.remove(0);
    c.host.release_lock();
    std::fs::write(&path, before).unwrap();
    c.restart_host().unwrap();
    steps(&mut c, 100);
    assert_eq!(said(&c), (seq + 1, logs), "only the root is");
    assert!(!c.host.mail_is_unstated());
}

/// Whoever runs the server hears who floods it, once, and for whom they
/// were isn't said. Ordinary writing says nothing.
#[test]
fn a_flood_is_told_with_a_name() {
    let (_d, mut c) = pack(412);
    told(&mut c);
    for n in 0..30 {
        say(&mut c, "alice", "bob", &format!("{n}"));
    }
    steps(&mut c, 100);
    assert_eq!(told(&mut c), []);
    c.host.set_mail_limits(MailLimits {
        points: 20,
        ..MailLimits::default()
    });
    c.link_device("carl2", "carl").unwrap();
    let core = &mut c.node("carl").unwrap().core;
    core.set_profile("Carl", None).unwrap();
    c.settle(20_000).unwrap();
    told(&mut c);
    let dana = device(&c, "dana");
    for n in 0..60u8 {
        let by = ["carl", "carl2"][usize::from(n % 2)];
        hand_over(&c, by, dana, vec![n; SIZES[0]]);
        steps(&mut c, 1);
    }
    let all = told(&mut c);
    let carl = c.identity("carl").unwrap();
    let [HostEvent::MailFlood { identity, name }] = &all[..] else {
        panic!("{all:?}");
    };
    assert_eq!((*identity, name.as_deref()), (carl, Some("Carl")));
}

#[test]
fn a_filling_server_says_so() {
    let (_d, mut c) = pack(413);
    for who in ["bob", "bob2", "dana"] {
        c.go_offline(who).unwrap();
    }
    c.host.set_mail_limits(MailLimits {
        all_slots: 40,
        least: 1,
        each: 100,
        ..MailLimits::default()
    });
    told(&mut c);
    for n in 0..40u8 {
        for to in ["bob", "bob2", "dana"] {
            let to = device(&c, to);
            hand_over(&c, "carl", to, vec![n; SIZES[0]]);
        }
    }
    steps(&mut c, 2000);
    let said: Vec<_> = told(&mut c)
        .into_iter()
        .filter(|e| matches!(e, HostEvent::MailFilling { .. }))
        .collect();
    assert!(
        said.is_empty(),
        "two of five are full, that isn't half: {said:?}"
    );
    let carl = device(&c, "carl");
    c.go_offline("carl").unwrap();
    for n in 0..40u8 {
        hand_over(&c, "alice", carl, vec![100 + n; SIZES[0]]);
    }
    steps(&mut c, 2000);
    assert!(told(&mut c).contains(&HostEvent::MailFilling { percent: 60 }));
}

/// A damaged file is no reason not to start, and is told.
#[test]
fn a_damaged_mailbox_is_told_and_stops_nothing() {
    let (_d, mut c) = pack(414);
    for junk in [true, false] {
        c.host.release_lock();
        let path = c.host_dir.join(shelf::FILE);
        let mut b = std::fs::read(&path).unwrap();
        if junk {
            b.truncate(5);
        } else {
            b[shelf::BASE + 20 * shelf::SLOT + 9] ^= 1;
            b[shelf::BASE + 20 * shelf::SLOT] = 1;
        }
        std::fs::write(&path, &b).unwrap();
        c.restart_host().unwrap();
        let (aside, pieces) = (junk, usize::from(!junk));
        let e = HostEvent::MailDamaged { aside, pieces };
        assert!(told(&mut c).contains(&e), "{junk}");
        say(&mut c, "alice", "bob", "still works");
        c.run_until(3000, |c| c.nodes["alice"].core.private_all_sent())
            .unwrap();
    }
}

/// A removal while all mailboxes are full. Nobody can chat while the server
/// is busy, so the longest step is what counts.
#[test]
#[ignore = "a measurement"]
fn a_removal_with_full_mailboxes() {
    use std::time::Instant;
    let memory = |what: &str| {
        let s = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
        let line = |k: &str| s.lines().find(|l| l.starts_with(k)).map(str::to_string);
        println!("{what}: {:?} {:?}", line("VmRSS"), line("VmHWM"));
    };
    for many in [1000u32, 20_000, 100_000] {
        let dir = tempfile::tempdir().unwrap();
        let people: Vec<PublicKey> = (0..100).map(|n| PublicKey([n; 32])).collect();
        let mut s = shelf::Shelf::open(dir.path()).unwrap();
        for n in 0..many {
            let mut e = vec![7; SIZES[0]];
            e[..4].copy_from_slice(&n.to_be_bytes());
            let to = people[n as usize % 100];
            s.put(to, hash_blake3(&e), &e).unwrap().unwrap();
        }
        assert!(s.sync());
        memory(&format!("{many} wait"));
        let (start, mut longest) = (Instant::now(), std::time::Duration::ZERO);
        let t = Instant::now();
        let mut done = s.now_at(&[Hash([1; 32])], true, &[]).unwrap().is_some();
        let first = t.elapsed();
        let mut steps = 1;
        while !done {
            let t = Instant::now();
            done = s.go_on().unwrap().is_some();
            s.sync();
            longest = longest.max(t.elapsed());
            steps += 1;
        }
        println!(
            "first {first:?}, longest after {longest:?}, {steps} steps, {:?}",
            start.elapsed()
        );
        memory("after");
        let t = Instant::now();
        drop(s);
        shelf::Shelf::open(dir.path()).unwrap();
        println!("opened in {:?}", t.elapsed());
    }
}
