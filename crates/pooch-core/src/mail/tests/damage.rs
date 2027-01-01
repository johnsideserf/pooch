//! The file with the private messages is damaged, missing or from another
//! day, or can't be opened for a while.

use super::random::step_or_crash;
use super::screens::{change, disk, offline, trouble, view};
use super::*;

/// Bob's app stops, `change` does something to one of his two files, and it
/// starts again.
fn spoil(c: &mut MemCommunity, name: &str, change: impl FnOnce(&mut Vec<u8>)) {
    let path = c.nodes["bob"].dir.join(name);
    c.go_offline("bob").unwrap();
    let mut bytes = std::fs::read(&path).unwrap();
    change(&mut bytes);
    std::fs::write(&path, &bytes).unwrap();
    c.come_back("bob").unwrap();
    steps(c, 60);
}

/// Whatever is wrong with it, everything else works, and it is said why
/// private messages don't.
#[test]
fn a_damaged_file_stops_nothing_else() {
    for name in [vault::FILE, vault::KEYS] {
        let (_d, mut c) = pack(600);
        say(&mut c, "alice", "bob", "one");
        steps(&mut c, 60);
        spoil(&mut c, name, |b| b[..8].copy_from_slice(b"whatever"));
        let was = files(&c.nodes["bob"].dir);
        let alice = c.identity("alice").unwrap();
        let carl = c.identity("carl").unwrap();
        let core = &mut c.node("bob").unwrap().core;
        let general = core.channel("general").unwrap();
        core.queue(general, draft("still here")).unwrap();
        assert_eq!(core.private_trouble(), Some(PrivateTrouble::Damaged));
        let talk = core.private_with(&alice);
        let closed = bag::CantWrite::Trouble(PrivateTrouble::Damaged);
        assert_eq!(core.private_can_write(&talk), Err(closed));
        let id = Hash([1; 32]);
        for e in [
            core.private_say(&alice, "two").map(drop),
            core.private_start(&[alice, carl]).map(drop),
            core.private_retry(1),
            core.private_discard(1),
            core.private_retry_letter(&id),
            core.private_drop_change(&id),
            core.private_forget(&id).map(drop),
            core.private_noticed(None),
        ] {
            let why = e.unwrap_err().to_string();
            assert!(why.contains("damaged"), "{why}");
            assert!(why.contains("Nothing was deleted"), "{why}");
        }
        // What the server sends isn't kept: there is nowhere to write it.
        let core = &mut c.node("bob").unwrap().core;
        core.private.hear(MailMsg::Hello { run: [1; 16] });
        assert!(core.private.hears_nothing());
        steps(&mut c, 100);
        let heard = c.nodes["alice"].core.view(&general).unwrap();
        assert!(heard.messages.iter().any(|m| m.text == "still here"));
        let now = files(&c.nodes["bob"].dir);
        for file in [vault::FILE, vault::KEYS] {
            assert!(now[file] == was[file], "{file}");
        }
    }
}

/// What comes meanwhile waits at the server. After starting anew it comes,
/// and what could still be read is there, and what couldn't is said.
#[test]
fn after_starting_anew_it_goes_on() {
    let (_d, mut c) = pack(602);
    c.go_offline("bob2").unwrap();
    let mut ends = Vec::new();
    for text in ["one", "two", "three"] {
        say(&mut c, "alice", "bob", text);
        steps(&mut c, 60);
        say(&mut c, "bob", "alice", &format!("{text}, yes"));
        steps(&mut c, 60);
        ends.push(files(&c.nodes["bob"].dir)[vault::FILE].len());
    }
    assert_eq!(texts(&c, "bob", "alice").len(), 6, "control");
    let core = &mut c.node("bob").unwrap().core;
    assert!(core.private_start_anew().is_err(), "nothing is wrong");
    // (The number of his last one is gone as well. It can be told from that.)
    let alice = c.identity("alice").unwrap();
    let private = &mut c.node("bob").unwrap().core;
    let talk = private.private_with(&alice);
    private.private.spoil(&[&b"n/"[..], &talk.0].concat());
    spoil(&mut c, vault::FILE, |b| {
        for at in (ends[0] + 40..ends[1]).step_by(100) {
            b[at] ^= 1;
        }
    });
    say(&mut c, "alice", "bob", "four");
    steps(&mut c, 200);
    assert!(!slots(&c.host_dir).is_empty(), "it waits there");
    assert!(texts(&c, "bob", "alice").is_empty());
    let core = &mut c.node("bob").unwrap().core;
    core.private_start_anew().unwrap();
    assert_eq!(core.private_trouble(), None);
    steps(&mut c, 200);
    let now = texts(&c, "bob", "alice");
    for text in ["one", "one, yes", "three", "three, yes", "four"] {
        assert!(now.iter().any(|t| t == text), "{text}: {now:?}");
    }
    assert!(c.nodes["bob"].core.private_unreadable().unopened > 0);
    c.restart("bob").unwrap();
    steps(&mut c, 100);
    assert_eq!(texts(&c, "bob", "alice"), now);
    assert!(c.nodes["bob"].core.private_unreadable().unopened > 0);
    // And his next one has a number of its own.
    say(&mut c, "bob", "alice", "back again");
    steps(&mut c, 100);
    let v = view(&c, "alice", "bob");
    assert!(v.messages.iter().all(|m| !m.twice) && v.missing == 0);
    assert_eq!(texts(&c, "alice", "bob").len(), 8);
}

/// The disk lets nobody write, and then not even open the file, and the
/// server hands the same message over again. It isn't confirmed.
#[test]
fn what_cant_be_read_back_isnt_confirmed() {
    let (_d, mut c) = pack(603);
    c.go_offline("bob2").unwrap();
    disk(&mut c, "bob", false);
    c.node("bob").unwrap().core.private.cant_open(true);
    say(&mut c, "alice", "bob", "once");
    assert!(trouble(&mut c, "bob", 400) > 0);
    let core = &c.nodes["bob"].core;
    assert_eq!(core.private_trouble(), Some(PrivateTrouble::Disk));
    // Chat goes on.
    let core = &mut c.node("bob").unwrap().core;
    let general = core.channel("general").unwrap();
    core.queue(general, draft("still here")).unwrap();
    trouble(&mut c, "bob", 100);
    let heard = c.nodes["alice"].core.view(&general).unwrap();
    assert!(heard.messages.iter().any(|m| m.text == "still here"));
    disk(&mut c, "bob", true);
    c.node("bob").unwrap().core.private.cant_open(false);
    trouble(&mut c, "bob", 300);
    assert_eq!(c.nodes["bob"].core.private_trouble(), None);
    c.restart("bob").unwrap();
    steps(&mut c, 100);
    assert_eq!(texts(&c, "bob", "alice"), ["once"]);
}

/// The same on the way out: no number is used for two messages.
#[test]
fn what_cant_be_read_back_isnt_sent_twice() {
    let (_d, mut c) = pack(604);
    offline(&mut c, "alice");
    say(&mut c, "alice", "bob", "one");
    disk(&mut c, "alice", false);
    c.node("alice").unwrap().core.private.cant_open(true);
    c.reconnect("alice");
    assert!(trouble(&mut c, "alice", 400) > 0);
    disk(&mut c, "alice", true);
    c.node("alice").unwrap().core.private.cant_open(false);
    trouble(&mut c, "alice", 300);
    say(&mut c, "alice", "bob", "two");
    steps(&mut c, 300);
    for who in ["bob", "bob2"] {
        let v = view(&c, who, "alice");
        assert_eq!(texts(&c, who, "alice"), ["one", "two"]);
        assert!(v.messages.iter().all(|m| !m.twice) && v.missing == 0);
    }
}

/// What happened to the two files of a device.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Harm {
    Flip,
    Cut,
    Gone,
    Older,
    BothOlder,
}

/// Somebody's files are damaged, cut off, gone or from another moment, and
/// they start anew. Whatever it was:
///
/// - every text that was shown is still there, or something says that one
///   is lost;
/// - none that was deleted comes back, unless both files were put back;
/// - if a number is used twice, whoever gets that is told.
#[test]
fn nothing_goes_without_a_word_when_files_are_damaged() {
    let cases = std::env::var("PROPTEST_CASES").ok();
    let cases: u64 = cases.and_then(|v| v.parse().ok()).unwrap_or(40);
    let (mut harmed, mut refused, mut twice) = (0, 0, 0);
    for seed in 0..cases.div_ceil(10).max(2) {
        let mut rng = SimRng::new(seed ^ 0xDA3A);
        let (_d, mut c) = pack(seed);
        let mut shown: BTreeMap<&str, BTreeMap<LetterId, String>> = BTreeMap::new();
        let mut deleted: BTreeMap<&str, BTreeSet<LetterId>> = BTreeMap::new();
        let mut old: BTreeMap<&str, Vec<BTreeMap<String, Vec<u8>>>> = BTreeMap::new();
        for n in 0..50 {
            let who = DEVICES[rng.index(4)];
            let with = if who.starts_with("alice") {
                "bob"
            } else {
                "alice"
            };
            let all = view(&c, who, with).messages;
            let me = c.identity(who).unwrap();
            let mine = all.iter().filter(|m| {
                m.author == me && matches!(m.shown, Shown::Text(_)) && m.state.is_some()
            });
            let mine: Vec<LetterId> = mine.map(|m| m.id).collect();
            match rng.below(10) {
                0..=4 => say(&mut c, who, with, &format!("{who} {n}")),
                5 if !mine.is_empty() => {
                    let target = mine[rng.index(mine.len())];
                    change(&mut c, who, with, Content::Delete { target });
                }
                6 if !mine.is_empty() => {
                    let target = mine[rng.index(mine.len())];
                    let text = format!("{who} {n} changed");
                    change(&mut c, who, with, Content::Edit { target, text });
                }
                7 if !all.is_empty() => {
                    let id = all[rng.index(all.len())].id;
                    let core = &mut c.node(who).unwrap().core;
                    core.private_forget(&id).unwrap();
                }
                _ => {}
            }
            for _ in 0..rng.range(1, 30) {
                step_or_crash(&mut c, seed);
            }
            // What each of them sees now.
            for who in DEVICES {
                let with = if who.starts_with("alice") {
                    "bob"
                } else {
                    "alice"
                };
                let (there, gone) = (
                    shown.entry(who).or_default(),
                    deleted.entry(who).or_default(),
                );
                for m in view(&c, who, with).messages {
                    match m.shown {
                        Shown::Text(t) => drop(there.insert(m.id, t)),
                        _ => {
                            there.remove(&m.id);
                            gone.insert(m.id);
                        }
                    }
                }
                // (Never sent, and so nothing of it shows.)
                let core = &c.nodes[who].core;
                there.retain(|id, _| matches!(core.private_shown(id), Some(Shown::Text(_))));
            }
            old.entry(who).or_default().push(files(&c.nodes[who].dir));
            if rng.below(8) > 0 {
                continue;
            }
            harmed += 1;
            let harm = [
                Harm::Flip,
                Harm::Cut,
                Harm::Gone,
                Harm::Older,
                Harm::BothOlder,
            ][rng.index(5)];
            let name = [vault::FILE, vault::KEYS][rng.index(2)];
            let path = |name: &str| c.nodes[who].dir.join(name);
            let days = &old[who];
            let day = &days[rng.index(days.len())];
            let (file, other) = (path(name), [path(vault::FILE), path(vault::KEYS)]);
            c.go_offline(who).unwrap();
            // (Closing wrote nothing: it was as it is after a crash.)
            let mut bytes = std::fs::read(&file).unwrap();
            match harm {
                Harm::Flip => {
                    let at = rng.index(bytes.len());
                    bytes[at] ^= 1 << rng.below(8);
                    std::fs::write(&file, &bytes).unwrap();
                }
                Harm::Cut => {
                    bytes.truncate(rng.index(bytes.len()));
                    std::fs::write(&file, &bytes).unwrap();
                }
                Harm::Gone => std::fs::remove_file(&file).unwrap(),
                Harm::Older => std::fs::write(&file, &day[name]).unwrap(),
                Harm::BothOlder => {
                    std::fs::write(&other[0], &day[vault::FILE]).unwrap();
                    std::fs::write(&other[1], &day[vault::KEYS]).unwrap();
                    // Nobody can tell. What was deleted since is back, and
                    // what came since is gone.
                    shown.remove(who);
                    deleted.remove(who);
                }
            }
            c.come_back(who).unwrap();
            let core = &mut c.node(who).unwrap().core;
            match core.private_trouble() {
                None => {}
                Some(why) => {
                    assert_eq!(why, PrivateTrouble::Damaged);
                    assert_ne!(harm, Harm::BothOlder, "{seed} {n}");
                    refused += 1;
                    core.private_start_anew().unwrap();
                }
            }
            let with = if who.starts_with("alice") {
                "bob"
            } else {
                "alice"
            };
            let v = view(&c, who, with);
            let said = c.nodes[who].core.private_unreadable().unopened + v.missing;
            for (id, text) in shown.get(who).into_iter().flatten() {
                let m = v.messages.iter().find(|m| m.id == *id);
                let there = m.is_some_and(|m| matches!(m.shown, Shown::Text(_)));
                assert!(
                    there || said > 0,
                    "{seed} {n}: {who} lost {text}, {harm:?} {name}"
                );
            }
            let now = v.messages.iter().map(|m| (m.id, &m.shown));
            let now: BTreeMap<LetterId, &Shown> = now.collect();
            for id in deleted.get(who).into_iter().flatten() {
                let back = now.get(id).is_some_and(|s| matches!(s, Shown::Text(_)));
                assert!(!back, "{seed} {n}: {who} has it back, {harm:?} {name}");
            }
            shown.remove(who);
        }
        steps(&mut c, 600);
        for who in DEVICES {
            let with = if who.starts_with("alice") {
                "bob"
            } else {
                "alice"
            };
            let v = view(&c, who, with);
            let core = &c.nodes[who].core;
            let mut numbers: BTreeMap<(PublicKey, u64), usize> = BTreeMap::new();
            for m in &v.messages {
                let l = core.private.letter(&m.id);
                *numbers.entry((l.device, l.n)).or_default() += 1;
            }
            for m in &v.messages {
                let l = core.private.letter(&m.id);
                let same = numbers[&(l.device, l.n)] > 1;
                twice += u32::from(same);
                assert!(!same || m.twice, "{seed}: {who} isn't told");
            }
        }
    }
    println!("{harmed} harmed, {refused} refused, {twice} numbers used twice and told");
    assert!(harmed > 5 && refused > 0);
}
