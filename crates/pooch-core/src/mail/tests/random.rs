//! Everything at once: frames are lost, doubled and late, apps and server
//! stop at any step, also between saving and saying so, an app's disk is
//! full for a while or can't even be read, and the server's
//! disk is put back to what it was before. Two people write to each other
//! and three in a group, and react, change and take back.
//!
//! In the end every device has every message once, what one device wrote in
//! its order, and everybody sees the same.

use std::sync::atomic::{AtomicUsize, Ordering};

use super::kinds::message;
use super::*;
use crate::error::CoreError;

/// So many were deleted before anybody had them.
static NEVER_SENT: AtomicUsize = AtomicUsize::new(0);
/// So many steps ended because a disk was full.
static DISK_FAILED: AtomicUsize = AtomicUsize::new(0);

const ALL: [&str; 5] = ["alice", "alice2", "bob", "bob2", "carl"];

#[test]
fn nothing_lost_nothing_twice() {
    let cases = std::env::var("PROPTEST_CASES").ok();
    let cases = cases.and_then(|v| v.parse::<u32>().ok()).unwrap_or(40);
    let seeds: Vec<u64> = match std::env::var("POOCH_MAIL_SEED") {
        Ok(s) => vec![s.parse().unwrap()],
        Err(_) => {
            let mut rng = SimRng::new(0x4A11);
            (0..cases.div_ceil(10).max(1))
                .map(|_| rng.next_u64())
                .collect()
        }
    };
    let many = seeds.len() >= 60;
    for seed in seeds {
        random_run(seed);
    }
    let never = NEVER_SENT.load(Ordering::Relaxed);
    let failed = DISK_FAILED.load(Ordering::Relaxed);
    println!("{never} deleted before they were out, {failed} failed writes");
    assert!((never > 0 && failed > 0) || !many);
}

pub(super) fn step_or_crash(c: &mut MemCommunity, seed: u64) {
    let all = c.nodes.values();
    let failed = all.filter(|n| n.core.private_trouble() == Some(PrivateTrouble::Disk));
    DISK_FAILED.fetch_add(failed.count(), Ordering::Relaxed);
    if let Err(e) = c.step() {
        assert_eq!(e.code(), "test.crash", "seed {seed}: {e}");
        let armed = |n: &crate::memnet::MemNode| n.core.groups().kill_armed();
        let fired: Vec<String> = c
            .nodes
            .iter()
            .filter(|(_, n)| !armed(n))
            .map(|(k, _)| k.clone())
            .collect();
        for who in fired {
            c.restart(&who).unwrap();
        }
    }
}

/// What was written, by conversation and device, and what of it was taken
/// back. A change only adds a `*`.
#[derive(Default)]
struct Wrote {
    all: BTreeMap<(Hash, &'static str), Vec<String>>,
    gone: BTreeSet<String>,
    /// What was deleted on one device only.
    forgot: BTreeMap<&'static str, BTreeSet<String>>,
}

/// Deletes something on this device only, or throws away what isn't signed
/// yet.
fn away_with_one(
    c: &mut MemCommunity,
    who: &'static str,
    talk: &Hash,
    put_back: bool,
    rng: &mut SimRng,
    wrote: &mut Wrote,
) {
    let me = c.identity(who).unwrap();
    let core = &mut c.node(who).unwrap().core;
    let v = core.private_view_of(talk, ALL_OF_IT);
    let unsent = v.unsent.iter().find_map(|u| match &u.content {
        Content::Message { text, .. } => Some((u.item, text.clone())),
        _ => None,
    });
    if let Some((item, text)) = unsent {
        core.private_discard(item).unwrap();
        let of = wrote.all.get_mut(&(*talk, who)).unwrap();
        of.retain(|t| *t != text);
        return;
    }
    if v.messages.is_empty() {
        return;
    }
    let m = &v.messages[rng.index(v.messages.len())];
    if let Shown::Text(t) = &m.shown {
        // What it wrote itself, an edit too, is gone for good once the server
        // had it for everybody. A server that is put back then can't get it
        // again (`deleted_here_and_then_lost_by_the_server_shows_as_missing`).
        if put_back && m.author == me {
            return;
        }
        if core.private_forget(&m.id).unwrap() == Forgotten::NeverSent {
            wrote.gone.insert(plain(t));
            NEVER_SENT.fetch_add(1, Ordering::Relaxed);
        }
        wrote.forgot.entry(who).or_default().insert(plain(t));
    }
}

fn plain(text: &str) -> String {
    text.trim_end_matches('*').to_string()
}

/// Something that `who` can do in `talk` now, besides writing a message.
fn about_a_message(
    c: &MemCommunity,
    who: &str,
    talk: &Hash,
    rng: &mut SimRng,
    wrote: &mut Wrote,
) -> Option<Content> {
    let me = c.identity(who).unwrap();
    let v = c.nodes[who].core.private_view_of(talk, ALL_OF_IT);
    let there = v.messages.iter().filter_map(|m| match &m.shown {
        Shown::Text(t) => Some((m.id, m.author, t.clone())),
        _ => None,
    });
    let there: Vec<_> = there.collect();
    if there.is_empty() {
        return None;
    }
    let (target, author, text) = there[rng.index(there.len())].clone();
    Some(match rng.below(4) {
        0 if author == me => {
            wrote.gone.insert(plain(&text));
            Content::Delete { target }
        }
        1 | 2 if author == me => Content::Edit {
            target,
            text: format!("{text}*"),
        },
        n => Content::React {
            target,
            emoji: ["🐶", "🦴"][n as usize % 2].into(),
            on: rng.below(3) > 0,
        },
    })
}

fn random_run(seed: u64) {
    let mut rng = SimRng::new(seed);
    let (_d, mut c) = pack(seed);
    let others = ["bob", "carl"].map(|p| c.identity(p).unwrap());
    let group = c
        .node("alice")
        .unwrap()
        .core
        .private_start(&others)
        .unwrap();
    let pair = c.nodes["alice"].core.private_with(&others[0]);
    say(&mut c, "alice", "bob", "alice 100");
    c.node("alice")
        .unwrap()
        .core
        .private_write(&group, message("alice 101"))
        .unwrap();
    steps(&mut c, 60);
    let mut wrote = Wrote::default();
    wrote
        .all
        .insert((pair, "alice"), vec!["alice 100".to_string()]);
    wrote
        .all
        .insert((group, "alice"), vec!["alice 101".to_string()]);
    let mut backup = files(&c.host_dir);
    let put_back = rng.below(2) == 0;
    // Losing one frame of a sign-in ends it, which no real connection does.
    // Those are lost by cutting the connection.
    c.net.set_faults_for(Some(CH_MAIL));
    for n in 0..80 {
        let who = ALL[rng.index(5)];
        let talk = if who == "carl" || rng.below(2) == 0 {
            group
        } else {
            pair
        };
        match rng.below(21) {
            // Somebody's disk is full, or has room again.
            19 | 20 => {
                let works = rng.below(2) == 0;
                let private = &mut c.node(who).unwrap().core.private;
                private.disk_fails(!works);
                private.cant_open(!works && rng.below(2) == 0);
            }
            // Nobody else's mailbox has room, or it has again.
            17 | 18 => {
                let slots = [0, MailLimits::default().slots][rng.index(2)];
                c.host.set_mail_limits(MailLimits {
                    slots,
                    ..MailLimits::default()
                });
            }
            16 if c.nodes[who].core.private.is_disk_full() => {}
            16 => away_with_one(&mut c, who, &talk, put_back, &mut rng, &mut wrote),
            k @ 0..=7 => {
                // (It says "couldn't be saved", and nobody counts on it.)
                if c.nodes[who].core.private.is_disk_full() {
                    let core = &mut c.node(who).unwrap().core;
                    assert!(core.private_write(&talk, message("lost")).is_err());
                    continue;
                }
                let text = format!("{who} {n}");
                let about = if k > 4 {
                    about_a_message(&c, who, &talk, &mut rng, &mut wrote)
                } else {
                    None
                };
                let what = match about {
                    Some(what) => what,
                    None => {
                        let of = wrote.all.entry((talk, who)).or_default();
                        of.push(text.clone());
                        message(&text)
                    }
                };
                match c.node(who).unwrap().core.private_write(&talk, what) {
                    Ok(_) => {}
                    Err(e) if e.code() == "test.crash" => c.restart(who).unwrap(),
                    Err(e) => panic!("seed {seed}: {e}"),
                }
            }
            8 if c.is_cut(who) => c.reconnect(who),
            8 => c.cut(who).unwrap(),
            9 => c.restart(who).unwrap(),
            10 => c.restart_host().unwrap(),
            11 | 12 => {
                let all = [Kill::BeforeDrop, Kill::BeforeMailKept, Kill::BeforeGot];
                let k = all[rng.index(3)];
                c.node(who).unwrap().core.groups_mut().kill_at(Some(k));
            }
            13 if !put_back || rng.below(2) == 0 => backup = files(&c.host_dir),
            13 => {
                c.host.release_lock();
                let mailbox = &backup[shelf::FILE];
                std::fs::write(c.host_dir.join(shelf::FILE), mailbox).unwrap();
                c.restart_host().unwrap();
            }
            _ => c.net.set_faults(Faults {
                drop_per_mille: rng.range(0, 500) as u32,
                dup_per_mille: rng.range(0, 300) as u32,
                min_delay: 1,
                max_delay: rng.range(1, 12),
            }),
        }
        for _ in 0..rng.range(1, 40) {
            step_or_crash(&mut c, seed);
        }
    }
    c.net.set_faults(Faults::NONE);
    c.host.set_mail_limits(MailLimits::default());
    // If the word that a copy was fetched got lost, its sender keeps the
    // copy until the server starts again. That does no harm.
    c.restart_host().unwrap();
    for who in ALL {
        c.reconnect(who);
        c.node(who).unwrap().core.private.disk_fails(false);
        c.node(who).unwrap().core.private.cant_open(false);
        c.node(who).unwrap().core.groups_mut().kill_at(None);
    }
    c.run_until(9000, |c| {
        let core = |w: &&str| &c.nodes[*w].core;
        let mut all = ALL.iter().map(core);
        all.all(|core| core.private_all_done() && core.private_trouble().is_none())
    })
    .unwrap_or_else(|e| {
        for w in ALL {
            let core = &c.nodes[w].core;
            let says = core.private.describe();
            eprintln!("{w}: {:?} synced {} {says}", core.auth(), core.synced());
        }
        panic!("seed {seed}: {e}")
    });
    steps(&mut c, 400);
    for talk in [pair, group] {
        let devices = if talk == pair { &ALL[..4] } else { &ALL[..] };
        compare(&c, &talk, devices, &wrote, seed);
    }
    assert!(slots(&c.host_dir).is_empty(), "seed {seed}");
}

fn compare(c: &MemCommunity, talk: &Hash, devices: &[&str], wrote: &Wrote, seed: u64) {
    let view = |who: &str| {
        let core = &c.nodes[who].core;
        assert_eq!(core.private_missed(), 0, "seed {seed}: {who}");
        let r = core.private_unreadable();
        assert_eq!(r, Unreadable::default(), "seed {seed}: {who}");
        let v = core.private_view_of(talk, ALL_OF_IT);
        let bare = core.private.without_text();
        assert_eq!(v.missing, 0, "seed {seed}: {who} {bare:#?}");
        let there = v.messages.into_iter().filter_map(|m| match m.shown {
            Shown::Text(t) => Some((t, m.reactions, m.twice)),
            _ => None, // taken back
        });
        there.collect::<Vec<_>>()
    };
    let first = view(devices[0]);
    for who in devices {
        let got = view(who);
        for ((of, author), all) in &wrote.all {
            if of != talk {
                continue;
            }
            let prefix = format!("{author} ");
            let theirs = got.iter().map(|(t, ..)| plain(t));
            let theirs: Vec<_> = theirs.filter(|t| t.starts_with(&prefix)).collect();
            let here = |t: &&String| {
                let forgot = wrote.forgot.get(who).is_some_and(|f| f.contains(*t));
                !wrote.gone.contains(*t) && !forgot
            };
            let all: Vec<_> = all.iter().filter(here).collect();
            assert_eq!(
                theirs.iter().collect::<Vec<_>>(),
                all,
                "seed {seed}: {author} at {who}"
            );
        }
        let sorted = |mut v: Vec<(String, _, bool)>| {
            v.retain(|(t, ..)| !wrote.forgot.values().any(|f| f.contains(&plain(t))));
            v.sort_by(|a, b| a.0.cmp(&b.0));
            v
        };
        assert_eq!(
            sorted(got),
            sorted(first.clone()),
            "seed {seed}: the same at {who}"
        );
    }
}
