//! Spike 16: working out long histories faster must not change a single
//! answer. The way it was done up to spike 15 is kept here, and both are
//! compared on random histories. The timings are not part of a normal run:
//!
//! ```text
//! cargo test -p pooch-identity --release --locked -- --ignored --nocapture
//! ```

use std::time::Instant;

use super::*;

type Labels = Vec<Option<Label<IdReason>>>;

/// [`Identities::resolve`] as it was in spike 15: for every removal, all
/// geneses and additions before it are judged again.
fn the_old_way(graph: &CausalGraph, entries: &[SignedEntry]) -> Labels {
    let mut ops = Ops::default();
    entries.iter().for_each(|e| ops.push(parse_op(e)));
    let mut labels: Labels = ops
        .parsed()
        .iter()
        .map(|op| match op {
            Some(Err(r)) => Some(Label::Out(r.clone())),
            _ => None,
        })
        .collect();
    let label = |v: Result<(), IdReason>| match v {
        Ok(()) => Label::In,
        Err(r) => Label::Out(r),
    };
    let (mut counts, mut gone) = (BitSet::default(), BitSet::default());
    let everything: BitSet = (0..graph.len()).collect();
    let (_, nodes) = ops.groups(&everything, |_| false);
    for (i, &n) in nodes.iter().enumerate() {
        if !ops.is_removal(n) {
            continue;
        }
        let past = graph.past(n);
        let mut held = gone.clone();
        past.keep_in(&mut held);
        let before = nodes[..i].iter().copied().filter(|&m| past.contains(m));
        ops.judge(graph, before, &held, &mut counts, |_, _| {});
        let verdict = ops.check(graph, &counts, n);
        put(&mut counts, n, verdict.is_ok());
        put(&mut gone, n, verdict.is_ok());
        labels[n] = Some(label(verdict));
    }
    let all = nodes.iter().copied();
    ops.judge(graph, all, &gone, &mut counts, |n, verdict| {
        labels[n] = Some(label(verdict));
    });
    for n in gone.iter() {
        if ops.meanwhile(graph, n, &gone).is_some() {
            labels[n] = Some(Label::Contested);
        }
    }
    labels
}

/// Numbers that look random and are the same in every run (xorshift).
struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 16) as usize % sides
    }
}

const KEYS: usize = 6;

/// A history of two people and an agent who add and remove devices out of
/// one small set of keys, so that they claim each other's. Anyone may build
/// on anything, as a liar would.
fn history(seed: u64) -> Log {
    let mut d = Dice(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let (mut log, g) = Log::new(&key(1));
    let ana = log.new_identity(&key(10), &[g]);
    let bob = log.new_identity(&key(11), &[g]);
    let agent = log.write(
        &key(12),
        Hash::ZERO,
        Body::IdentityGenesis(IdentityGenesis::Agent { of: ana }),
        &[ana],
    );
    let who = [ana, ana, ana, bob, agent];
    let device = |n: usize| key(10 + n as u8);
    for _ in 0..5 + d.roll(45) {
        // Mostly on something recent, or hardly anything would count.
        let len = log.entries.len();
        let pick = |d: &mut Dice| match d.roll(4) {
            0 => log.entries[d.roll(len)].id(),
            _ => log.entries[len - 1 - d.roll(len.min(4))].id(),
        };
        let mut seen = vec![pick(&mut d), pick(&mut d)];
        seen.sort();
        seen.dedup();
        let (signer, named) = (device(d.roll(KEYS)), device(d.roll(KEYS)));
        let id = who[d.roll(who.len())];
        match d.roll(9) {
            0 => {
                log.new_identity(&signer, &seen);
            }
            1..=5 => {
                log.add(&signer, id, &named, &seen);
            }
            _ => {
                log.remove(&signer, id, &named, &seen);
            }
        }
    }
    log
}

fn cases() -> u64 {
    let given = std::env::var("PROPTEST_CASES").ok();
    given.and_then(|v| v.parse().ok()).unwrap_or(48) * 40
}

#[test]
fn a_group_is_worked_out_without_looking_into_another() {
    // Bob's removal of a device names one that somebody added to Ana. Their
    // chains are otherwise strangers, and are worked out in any order (a
    // hash map's): her answers mustn't depend on which came first.
    let log = history(63878);
    let old = the_old_way(&log.graph, &log.entries);
    for _ in 0..50 {
        assert_eq!(log.resolve().labels, old);
    }
}

#[test]
fn random_histories_have_the_same_answers_as_before() {
    let [mut valid, mut stands, mut mutual, mut void, mut claimed] = [0; 5];
    for seed in 1..=cases() {
        let log = history(seed);
        let (new, old) = (log.resolve().labels, the_old_way(&log.graph, &log.entries));
        for (n, (a, b)) in new.iter().zip(&old).enumerate() {
            assert_eq!(a, b, "seed {seed}, entry {n}");
        }
        let removes = |n: usize| matches!(parse_op(&log.entries[n]), Some(Ok(IdOp::Remove { .. })));
        for (n, l) in new.iter().enumerate() {
            match l {
                Some(Label::In) if removes(n) => stands += 1,
                Some(Label::In) => valid += 1,
                Some(Label::Contested) => mutual += 1,
                Some(Label::Out(IdReason::ConcurrentRevocation)) => void += 1,
                Some(Label::Out(IdReason::DeviceKeyInUse)) => claimed += 1,
                _ => {}
            }
        }
    }
    // They do get to the hard cases.
    let got = [valid, stands, mutual, void, claimed];
    assert!(got.iter().all(|n| *n > 10), "{got:?}");
}

fn many(n: u32) -> SigningKey {
    let mut seed = [77; 32];
    seed[..4].copy_from_slice(&n.to_le_bytes());
    SigningKey::from_seed(seed)
}

/// One device adds and removes others, one after the other.
fn one_by_one(entries: u32) -> Log {
    let (mut log, g) = Log::new(&key(1));
    let id = log.new_identity(&many(0), &[g]);
    let mut seen = id;
    for n in 1..=entries / 2 {
        seen = log.add(&many(0), id, &many(n), &[seen]);
        seen = log.remove(&many(0), id, &many(n), &[seen]);
    }
    log
}

/// Every device adds the next, which removes it. With `contested`, the
/// first device was removed by another one that saw none of it, so that
/// everything hangs in the air.
fn relay(entries: u32, contested: bool) -> Log {
    let (mut log, g) = Log::new(&key(1));
    let id = log.new_identity(&key(2), &[g]);
    let start = log.add(&key(2), id, &many(0), &[id]);
    let mut seen = start;
    for n in 0..entries / 2 {
        seen = log.add(&many(n), id, &many(n + 1), &[seen]);
        seen = log.remove(&many(n + 1), id, &many(n), &[seen]);
    }
    if contested {
        log.remove(&key(2), id, &many(0), &[start]);
    }
    log
}

/// One device adds many, each without having seen the others, and another
/// removes each of them.
fn at_once(entries: u32) -> Log {
    let (mut log, g) = Log::new(&key(1));
    let id = log.new_identity(&key(2), &[g]);
    let start = log.add(&key(2), id, &key(3), &[id]);
    for n in 0..entries / 2 {
        let added = log.add(&key(2), id, &many(n), &[start]);
        log.remove(&key(3), id, &many(n), &[added]);
    }
    log
}

/// The worst we could think of: a long chain that hangs in the air, and at
/// its end removals that take turns in knowing why and not knowing. Each
/// has to be worked out from the start.
fn on_purpose(entries: u32) -> Log {
    let (mut log, g) = Log::new(&key(1));
    let id = log.new_identity(&key(2), &[g]);
    let start = log.add(&key(2), id, &many(0), &[id]);
    let gone = log.remove(&key(2), id, &many(0), &[start]);
    let mut seen = start;
    for n in 0..entries / 2 {
        seen = log.add(&many(n), id, &many(n + 1), &[seen]);
    }
    let last = many(entries / 2);
    for n in 0..entries / 2 {
        let knows: &[EntryId] = if n % 2 == 0 { &[seen] } else { &[seen, gone] };
        log.remove(&last, id, &many(1 + n % 100), knows);
    }
    log
}

/// A chain longer than any stack would allow if this were recursive.
#[test]
fn a_long_chain_needs_no_deep_stack() {
    let log = relay(3000, true);
    let entries = log.entries.len();
    let run = std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(move || log.resolve().labels.len())
        .unwrap();
    assert_eq!(run.join().unwrap(), entries);
}

#[test]
#[ignore = "measures how long it takes; run it in a release build"]
fn how_long_long_histories_take() {
    type Shape = (&'static str, fn(u32) -> Log);
    let shapes: [Shape; 5] = [
        ("one after the other", one_by_one),
        ("each removes the last", |n| relay(n, false)),
        ("the same, contested", |n| relay(n, true)),
        ("all at once", at_once),
        ("slow on purpose", on_purpose),
    ];
    for (name, shape) in shapes {
        for entries in [500, 1000, 2000, 4000] {
            let log = shape(entries);
            let start = Instant::now();
            let new = log.resolve().labels;
            let after = start.elapsed();
            let start = Instant::now();
            let old = the_old_way(&log.graph, &log.entries);
            let before = start.elapsed();
            assert_eq!(new, old);
            println!("{name:<22} {entries:>5} entries: before {before:>10.1?}, now {after:>10.1?}");
        }
    }
}
