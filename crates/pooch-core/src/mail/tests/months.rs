//! Four months in a few seconds: devices that are away for longer than the
//! server keeps something, that get lost and are replaced, a server that is
//! off or put back from yesterday's copy, full mailboxes.
//!
//! Nothing may be lost without a word: whatever isn't there on a device is
//! counted there, and devices that weren't away for long have everything.

use std::cell::Cell;

use super::kinds::{message, write};
use super::*;

thread_local! {
    static DAYS: Cell<u64> = const { Cell::new(0) };
}

fn ms() -> u64 {
    crate::entries::now_ms() + DAYS.get() * 86_400_000
}

fn secs() -> u64 {
    ms() / 1000
}

/// A message, and who wrote it with which device.
#[derive(Debug)]
struct Said {
    talk: Hash,
    by: String,
    text: String,
    day: u64,
}

/// A device: whose, since when, and when it was away for how long.
#[derive(Debug)]
struct Dev {
    name: String,
    whose: &'static str,
    since: u64,
    away: Option<u64>,
    longest: u64,
}

fn person(name: &str) -> &'static str {
    ["alice", "bob", "carl"]
        .into_iter()
        .find(|p| name.starts_with(p))
        .unwrap()
}

fn clocks(c: &mut MemCommunity, new_day: bool) {
    for n in c.nodes.values_mut() {
        n.core.set_clock(ms);
        if new_day {
            n.core.private.day_is_over();
        }
    }
    c.host.set_clock(secs);
}

fn run(seed: u64) -> (usize, usize) {
    DAYS.set(0);
    let mut rng = SimRng::new(seed);
    let (_d, mut c) = pack(seed);
    let others = ["bob", "carl"].map(|p| c.identity(p).unwrap());
    let core = &mut c.node("alice").unwrap().core;
    let group = core.private_start(&others).unwrap();
    let pair = core.private_with(&others[0]);
    say(&mut c, "alice", "bob", "first");
    write(&mut c, "alice", &group, message("first here"));
    steps(&mut c, 60);
    let mut devs: Vec<Dev> = ["alice", "alice2", "bob", "bob2", "carl"]
        .map(|n| Dev {
            name: n.into(),
            whose: person(n),
            since: 0,
            away: None,
            longest: 0,
        })
        .into();
    let mut said: Vec<Said> = Vec::new();
    let mut backup = files(&c.host_dir);
    // Whether that copy is from before a removal, and whether one like that
    // was put back.
    let (mut old_copy, mut no_proof) = (false, false);
    let (lost_on, swapped) = (rng.range(20, 110), rng.range(20, 110));
    for day in 1..=130u64 {
        DAYS.set(day);
        // Carl, or somebody's second device, is away for very long.
        if day == 10 {
            let who = [1, 3, 4][rng.index(3)];
            c.go_offline(&devs[who].name).unwrap();
            devs[who].away = Some(day);
        }
        for d in &mut devs {
            let long = d.away.is_some_and(|since| day < since + 100) && d.longest == 0;
            match d.away {
                Some(since) if since == 10 && long => {}
                Some(since) if day > since + 2 && rng.below(6) == 0 => {
                    c.come_back(&d.name).unwrap();
                    (d.away, d.longest) = (None, d.longest.max(day - since));
                }
                None if rng.below(25) == 0 => {
                    c.go_offline(&d.name).unwrap();
                    d.away = Some(day);
                    d.longest = d.longest.max(1);
                }
                _ => {}
            }
        }
        match rng.below(12) {
            0 => {
                c.host.release_lock();
                let mailbox = &backup[shelf::FILE];
                std::fs::write(c.host_dir.join(shelf::FILE), mailbox).unwrap();
                no_proof |= old_copy;
            }
            1 | 2 => c.host.set_mail_limits(MailLimits {
                slots: 0,
                ..MailLimits::default()
            }),
            _ => c.host.set_mail_limits(MailLimits::default()),
        }
        let limits = rng.below(6) == 0;
        c.restart_host().unwrap(); // a day for the server
        clocks(&mut c, true);
        if limits {
            c.host.set_mail_limits(MailLimits {
                slots: 0,
                ..MailLimits::default()
            });
        }
        steps(&mut c, 60);
        backup = files(&c.host_dir);
        old_copy = false;
        // A phone is lost, and a new one takes its place.
        for (on, old) in [(lost_on, "alice2"), (swapped, "bob2")] {
            let first = person(old);
            let there = |n: &str| devs.iter().find(|d| d.name == n).unwrap().away.is_none();
            if day != on || !there(first) {
                continue;
            }
            // (What it still had to send is lost with it.)
            if there(old) && !c.nodes[old].core.private_all_done() {
                continue;
            }
            let key = device(&c, old);
            let core = &mut c.node(first).unwrap().core;
            core.remove_device(&key, OnPurpose::default()).unwrap();
            old_copy = true;
            steps(&mut c, 100);
            if there(old) {
                c.go_offline(old).unwrap();
            }
            devs.retain(|d| d.name != old);
            let name = format!("{first}3");
            c.link_device(&name, first).unwrap();
            clocks(&mut c, false);
            steps(&mut c, 300);
            devs.push(Dev {
                whose: first,
                since: day,
                away: None,
                longest: 0,
                name,
            });
        }
        for _ in 0..rng.below(3) {
            let here: Vec<&Dev> = devs.iter().filter(|d| d.away.is_none()).collect();
            if here.is_empty() {
                continue;
            }
            let d = here[rng.index(here.len())];
            let talks = c.nodes[&d.name].core.private_talks();
            let talk = [pair, group][rng.index(2)];
            if !talks.iter().any(|t| t.id == talk) {
                continue;
            }
            let text = format!("{} on day {day}, {}", d.name, said.len());
            write(&mut c, &d.name.clone(), &talk, message(&text));
            said.push(Said {
                talk,
                by: d.name.clone(),
                text,
                day,
            });
            steps(&mut c, 20);
        }
    }
    c.host.set_mail_limits(MailLimits::default());
    for d in &mut devs {
        if let Some(since) = d.away.take() {
            c.come_back(&d.name).unwrap();
            d.longest = d.longest.max(130 - since);
        }
    }
    clocks(&mut c, false);
    c.restart_host().unwrap();
    c.host.set_clock(secs);
    let quiet = |c: &MemCommunity| {
        devs.iter()
            .all(|d| c.nodes[&d.name].core.private_all_done())
    };
    c.run_until(9000, quiet).unwrap();
    // One more from everybody: now every gap shows.
    for d in &devs {
        let talks = c.nodes[&d.name].core.private_talks();
        for t in talks {
            write(&mut c, &d.name, &t.id, message("bye"));
            steps(&mut c, 30);
        }
    }
    steps(&mut c, 300);
    c.run_until(9000, quiet).unwrap();
    let (mut there, mut gone) = (0, 0);
    for d in &devs {
        let core = &c.nodes[&d.name].core;
        // A server that was put back from before a removal has nothing any
        // more that shows what waited then. Those letters are refused, and
        // counted.
        let mut r = core.private_unreadable();
        let refused = if no_proof {
            std::mem::take(&mut r.refused)
        } else {
            0
        };
        assert_eq!(r, Unreadable::default(), "seed {seed}: {}", d.name);
        let mut lacks = Vec::new();
        let mut missing = core.private_missed() + refused;
        for talk in [pair, group] {
            let v = core.private_view_of(&talk, ALL_OF_IT);
            missing += v.missing;
            let has: Vec<&Shown> = v.messages.iter().map(|m| &m.shown).collect();
            for s in said.iter().filter(|s| s.talk == talk && s.day > d.since) {
                let n = has.iter().filter(|h| ***h == Shown::Text(s.text.clone()));
                match n.count() {
                    0 if talk == group || d.whose != "carl" => lacks.push(s),
                    0 => {}
                    1 => there += 1,
                    _ => panic!("seed {seed}: twice at {}: {s:?}", d.name),
                }
            }
        }
        // Somebody whose device was lost may have been the only one to know
        // of its last letters.
        let known: Vec<_> = lacks
            .iter()
            .filter(|s| devs.iter().any(|d| d.name == s.by))
            .collect();
        gone += lacks.len();
        let what = format!("seed {seed}: {d:?} lacks {lacks:#?}, says {missing}");
        assert!(known.len() as u64 <= missing, "{what}");
        assert!(d.longest > 80 || known.len() as u64 <= refused, "{what}");
    }
    (there, gone)
}

#[test]
fn nothing_is_lost_without_a_word_in_four_months() {
    let cases = std::env::var("PROPTEST_CASES").ok();
    let cases = cases.and_then(|v| v.parse::<u32>().ok()).unwrap_or(20);
    let one = std::env::var("POOCH_MAIL_SEED").ok();
    let mut rng = SimRng::new(0x4A12);
    let seeds: Vec<u64> = match one {
        Some(s) => vec![s.parse().unwrap()],
        None => (0..cases.div_ceil(10)).map(|_| rng.next_u64()).collect(),
    };
    let (mut there, mut gone) = (0, 0);
    for seed in seeds {
        let (t, g) = run(seed);
        (there, gone) = (there + t, gone + g);
    }
    println!("{there} are there, {gone} are gone and counted");
}
