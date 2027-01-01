//! What long histories cost whoever receives them. Not part of a normal
//! run:
//!
//! ```text
//! cargo test -p pooch-log --release --locked --test speed -- --ignored --nocapture
//! ```

#![allow(clippy::unwrap_used)]

mod common;

use std::time::{Duration, Instant};

use common::World;
use pooch_auth::MembershipView;
use pooch_crypto::{AeadAlg, SigningKey};
use pooch_log::{CommunityStore, Opened};
use pooch_wire::body::{Body, DeviceChange, Message, React};
use pooch_wire::dag::LogGraph;
use pooch_wire::envelope::Sealed;
use pooch_wire::{EntryId, SignedEntry};

fn device(n: u32) -> SigningKey {
    let mut seed = [77; 32];
    seed[..4].copy_from_slice(&n.to_le_bytes());
    SigningKey::from_seed(seed)
}

/// Seals an entry (here with nothing), as in every real channel.
fn sealed(e: &SignedEntry, by: &SigningKey) -> SignedEntry {
    let mut f = e.entry().clone();
    f.alg.aead = AeadAlg::XChaCha20Poly1305;
    f.epoch = Some(0);
    f.body = Sealed {
        key_id: [0; 16],
        nonce: [0; 24],
        ciphertext: f.body,
        refs: None,
    }
    .encode();
    f.sign(by)
}

/// What it costs the server to say that there is no room for one more
/// thread: 24,000 of them, by 200 people.
#[test]
#[ignore = "measures; run it in a release build, see above"]
fn what_a_refused_thread_costs() {
    use pooch_log::LogLimits;
    use pooch_wire::body::ThreadOpen;
    let (mut w, owner, _, bob, _, ch) = common::community();
    let mut people = Vec::new();
    let mut on = ch;
    for n in 0..200u8 {
        let p = w.identity(40 + n, &[on]);
        on = w.add(&owner, &p, &[p.id]);
        people.push(p);
    }
    let root = w.say(&bob, ch, "root", &[], &[on]);
    for n in 0..24_000 {
        let p = &people[n % 200];
        let title = format!("{n}");
        let open = Body::ThreadOpen(ThreadOpen { root, title });
        let ends = w.store.heads(&ch);
        let thread = w.post(p, ch, open, &ends, &[on]);
        w.say(p, thread, "hi", &[], &[on]);
    }
    let start = Instant::now();
    let me = &people[0];
    for _ in 0..256 {
        let with = |_: &_, _: &_| true;
        let may = w
            .store
            .may_start_a_log(&me.id, &me.key.public(), LogLimits::default(), with);
        assert!(!may);
    }
    println!("256 refused threads: {:?}", start.elapsed());
    let who: Vec<_> = people.iter().map(|p| (p.id, p.key.public())).collect();
    let start = Instant::now();
    w.store
        .may_start_logs(&who, LogLimits::default(), |_, _| false);
    println!("200 people asked at once: {:?}", start.elapsed());
}

/// How long it takes to judge `entries` messages of somebody who is banned
/// now, written in so many lines that don't cite each other.
fn judging_somebody_banned(entries: usize, lines: usize) -> Duration {
    let (mut w, owner, _, bob, _, ch) = common::community();
    let mut tips: Vec<EntryId> = Vec::new();
    let mut all = Vec::new();
    for n in 0..entries {
        let body = Body::Message(Message {
            text: "hello".into(),
            ..Message::default()
        });
        let parents: Vec<_> = tips.get(n % lines).copied().into_iter().collect();
        let e = w.sign(&bob.key, bob.id, ch, &body, &parents, &[ch], None, None);
        let e = sealed(&e, &bob.key);
        match tips.get_mut(n % lines) {
            Some(t) => *t = e.id(),
            None => tips.push(e.id()),
        }
        w.store.insert_signed(e.clone()).unwrap();
        all.push(e.id());
    }
    let ban = w.ban(&owner, &bob, &[ch]);
    tips.sort();
    w.anchor(&owner, (&[ch], &[(ch, &tips)]), (&[ban], &[(ch, &tips)]));
    let start = Instant::now();
    assert!(all.iter().all(|e| w.status(e).is_accepted()));
    start.elapsed()
}

/// Two lines side by side, as two devices write that don't cite each other,
/// cost about as much as one.
#[test]
fn a_removed_members_two_lines_are_judged_quickly() {
    let one = judging_somebody_banned(20_000, 1);
    let two = judging_somebody_banned(20_000, 2);
    println!("one line {one:.1?}, two lines {two:.1?}");
    assert!(two < 5 * one, "one line {one:.1?}, two lines {two:.1?}");
}

/// The same with all that somebody can write at once, in a day and in a
/// week.
#[test]
#[ignore = "measures; run it in a release build"]
fn how_long_judging_somebody_banned_takes() {
    for entries in [25_000, 197_800, 1_234_600] {
        println!(
            "{entries} entries: one line {:.1?}, two lines {:.1?}",
            judging_somebody_banned(entries, 1),
            judging_somebody_banned(entries, 2)
        );
    }
}

/// What the server's limits are worked out with: how much memory a point
/// takes (one for each entry and each full KiB of it) in a store.
#[test]
#[cfg(target_os = "linux")]
#[ignore = "measures; run it in a release build"]
fn how_much_memory_messages_take() {
    let memory = || -> usize {
        let status = std::fs::read_to_string("/proc/self/status").unwrap();
        let line = status.lines().find(|l| l.starts_with("VmRSS:")).unwrap();
        line.split_whitespace().nth(1).unwrap().parse().unwrap()
    };
    for (size, entries) in [(100, 100_000), (600, 100_000), (25_000, 8_000)] {
        let (w, _, _, bob, _, ch) = common::community();
        let (mut store, mut last) = (w.store.clone(), Vec::new());
        let (before, mut points) = (memory(), 0);
        for seq in 1..=entries {
            let body = Body::Message(Message {
                text: "x".repeat(size),
                ..Message::default()
            });
            let e = pooch_wire::Entry {
                community: w.community,
                log: ch,
                kind: body.kind(),
                author: bob.id,
                seq,
                parents: std::mem::take(&mut last),
                auth_heads: vec![ch],
                body: body.encode(),
                ..pooch_wire::Entry::default()
            };
            let e = sealed(&e.sign(&bob.key), &bob.key);
            last.push(e.id());
            points += 1 + e.bytes().len() / 1024;
            store.insert_signed(e).unwrap();
        }
        let grown = memory() - before;
        println!(
            "text of {size}: {} kB for {entries} entries, {:.2} kB for each point",
            grown,
            grown as f64 / points as f64
        );
        assert_eq!(store.heads(&ch).len(), 1);
    }
}

/// A channel with many messages, and one where every other entry is by
/// somebody who never cites the others and reacts to their own old
/// messages, so that every reaction asks a question that needs a long walk.
#[test]
#[ignore = "measures how long it takes; run it in a release build"]
fn how_long_a_long_channel_takes() {
    for (awkward, entries) in [
        (false, 10_000),
        (false, 100_000),
        (true, 10_000),
        (true, 100_000),
    ] {
        let (mut w, _, alice, bob, _, ch) = common::community();
        let mut all = Vec::new();
        let (mut last, mut own): (Vec<_>, Vec<_>) = (Vec::new(), Vec::new());
        for n in 0..entries {
            let mine = awkward && n % 2 == 1;
            let body = match own.get(n % 50) {
                Some(target) if mine && n > 100 => Body::React(React {
                    target: *target,
                    emoji: "x".into(),
                    on: true,
                }),
                _ => Body::Message(Message {
                    text: "hello".into(),
                    ..Message::default()
                }),
            };
            let by = if mine { &bob } else { &alice };
            let parents: Vec<_> = match own.last() {
                Some(o) if mine => vec![*o],
                Some(o) => last.iter().chain([o]).copied().collect(),
                None => last.clone(),
            };
            let e = w.sign(&by.key, by.id, ch, &body, &parents, &[ch], None, None);
            let e = sealed(&e, &by.key);
            if mine {
                own.push(e.id());
            } else {
                last = vec![e.id()];
            }
            all.push(e);
        }
        let start = Instant::now();
        for e in &all {
            assert!(w.store.insert_signed(e.clone()).unwrap().new);
        }
        let load = start.elapsed();
        let start = Instant::now();
        assert!(
            all.iter()
                .all(|e| w.store.status(&e.id()).unwrap().is_accepted())
        );
        let statuses = start.elapsed();
        let start = Instant::now();
        let view = w.store.channel_view_with(&ch, &|e| {
            let plain = Sealed::decode(&e.entry().body).ok()?.ciphertext;
            let body = Body::decode(e.entry().kind, &plain).ok()?;
            Some(Opened { body, origin: None })
        });
        assert_eq!(view.unwrap().hidden, 0);
        println!(
            "{entries:>6} entries, awkward {awkward}: stored {load:.1?}, \
             judged {statuses:.1?}, shown {:.1?}",
            start.elapsed()
        );
    }
}

fn look(w: &World, ch: &EntryId) -> Duration {
    let start = Instant::now();
    let view = w.store.channel_view_with(ch, &|e| {
        let plain = Sealed::decode(&e.entry().body).ok()?.ciphertext;
        let body = Body::decode(e.entry().kind, &plain).ok()?;
        Some(Opened { body, origin: None })
    });
    assert_eq!(view.unwrap().hidden, 0);
    start.elapsed()
}

/// Does an ordinary channel get slower because somebody has filled the room
/// for kept answers in others? Here 10,000 entries by four people who always
/// write at the same moment, a third of them reactions. One of them is
/// offline for a while, so there are answers to be kept here too.
#[test]
#[ignore = "measures how long it takes; run it in a release build"]
fn how_long_an_ordinary_channel_takes_beside_flooded_ones() {
    let (mut w, owner, alice, bob, carol, ch) = common::community();
    let people = [&owner, &alice, &bob, &carol];
    let mut all: Vec<EntryId> = Vec::new();
    let mut offline = None;
    for round in 0..2500 {
        let heads = w.store.heads(&ch);
        for by in people {
            let body = match all.len().checked_sub(1 + all.len() % 40) {
                Some(n) if all.len().is_multiple_of(3) => Body::React(React {
                    target: all[n - n % 3 - usize::from(n % 3 == 0)],
                    emoji: "x".into(),
                    on: round % 2 == 0,
                }),
                _ => Body::Message(Message::default()),
            };
            let cites = match offline {
                Some(own) if by.id == carol.id && (1000..1500).contains(&round) => vec![own],
                _ => heads.clone(),
            };
            let e = w.sign(&by.key, by.id, ch, &body, &cites, &[ch], None, None);
            let e = sealed(&e, &by.key);
            w.store.insert_signed(e.clone()).unwrap();
            all.push(e.id());
            if by.id == carol.id {
                offline = Some(e.id());
            }
        }
    }
    let average = |w: &World| (0..50).map(|_| look(w, &ch)).sum::<Duration>() / 50;
    println!(
        "alone: first {:.1?}, then {:.1?}",
        look(&w, &ch),
        average(&w)
    );

    // Lines side by side that never cite each other, and questions about
    // places of one and of the other.
    let id = |n: usize| pooch_wire::Hash(std::array::from_fn(|i| (n >> (8 * (i % 8))) as u8));
    let flood = || {
        let mut g = LogGraph::new();
        for n in 0..200_000usize {
            let own: Vec<_> = n.checked_sub(2).map(id).into_iter().collect();
            g.insert(id(n), &own).unwrap();
        }
        g
    };
    let asked = || -> Vec<Vec<usize>> {
        let near = |n: usize| (0..5).map(move |by| vec![n, n + 1 + 2 * by]);
        (0..199_980).flat_map(near).collect()
    };
    let floods = [flood(), flood(), flood()];
    let start = Instant::now();
    floods.iter().for_each(|g| drop(g.latest(asked())));
    let kept = || floods.iter().map(LogGraph::kept_bytes).sum::<usize>() >> 10;
    println!("flooded: {} kB kept, in {:.1?}", kept(), start.elapsed());
    println!("then: {:.1?}, {} kB of the flood kept", average(&w), kept());
    let turns = (0..10).map(|n| {
        floods[n % 3].latest(asked());
        look(&w, &ch)
    });
    let turns = turns.sum::<Duration>() / 10;
    println!("in turns with looks at those: {turns:.1?}, {} kB", kept());
    let copy = w.store.clone();
    w.store = copy;
    println!("a fresh copy, first: {:.1?}", look(&w, &ch));
}

/// The app looks at a channel again after each entry that comes in. Somebody
/// there edits one message once a second for an hour, after all they may
/// write at once.
#[test]
#[cfg(target_os = "linux")]
#[ignore = "measures; run it in a release build"]
fn how_much_memory_an_hour_of_editing_takes() {
    let memory = || -> usize {
        let status = std::fs::read_to_string("/proc/self/status").unwrap();
        let line = status.lines().find(|l| l.starts_with("VmRSS:")).unwrap();
        line.split_whitespace().nth(1).unwrap().parse().unwrap()
    };
    let (mut w, _, alice, bob, _, ch) = common::community();
    let say = |w: &mut World, by: &common::Person, body: Body, cites: &[EntryId]| {
        let e = w.sign(&by.key, by.id, ch, &body, cites, &[ch], None, None);
        let e = sealed(&e, &by.key);
        w.store.insert_signed(e.clone()).unwrap();
        e.id()
    };
    say(&mut w, &alice, Body::Message(Message::default()), &[]);
    let target = say(&mut w, &bob, Body::Message(Message::default()), &[]);
    let (mut last, mut before) = (target, 0);
    for n in 0..12_500 + 3600 {
        let text = format!("{n}");
        let edit = Body::Edit(pooch_wire::body::Edit { target, text });
        last = say(&mut w, &bob, edit, &[last]);
        if n == 12_500 {
            before = memory();
        }
        if n >= 12_500 {
            look(&w, &ch);
        }
    }
    println!("{} MB more", (memory() - before) / 1024);
}

/// Spike 16: a long history of devices. The entries come one at a time, and
/// the store works everything out again for each.
#[test]
#[ignore = "measures how long it takes; run it in a release build"]
fn how_long_receiving_many_device_entries_takes() {
    for entries in [250, 500, 1000, 2000] {
        let (mut w, owner) = World::new();
        let log = w.community;
        let mut seen = w.genesis();
        for n in 0..entries / 2 {
            let device = device(n).public();
            for body in [
                Body::DeviceAdd(DeviceChange { device }),
                Body::DeviceRemove(DeviceChange { device }),
            ] {
                let e = w.sign(&owner.key, owner.id, log, &body, &[seen], &[], None, None);
                seen = e.id();
            }
        }
        let start = Instant::now();
        let view = MembershipView::build(w.entries.clone()).unwrap();
        let once = start.elapsed();
        assert_eq!(view.devices_of(&owner.id).len(), 1);

        let start = Instant::now();
        let mut store = CommunityStore::new(w.entries[0].bytes()).unwrap();
        for e in &w.entries[1..] {
            store.insert(e.bytes()).unwrap();
        }
        let all = start.elapsed();
        assert_eq!(store.len(), w.entries.len());
        println!(
            "{entries:>5} entries: worked out once {once:>9.1?}, received one by one {all:>9.1?}"
        );
    }
}
