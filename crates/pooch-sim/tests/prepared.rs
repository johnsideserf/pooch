//! An app goes back past a slot for which it had a Commit prepared, and then
//! comes back to it. openmls can apply a device's own Commit only with the
//! state it was prepared with, so that has to be there still: nobody else
//! can let the app in again.
//!
//! The server is out of reach here while the owner and Bob, an admin, each
//! ban somebody. Bob's Commits reach the server first (from somebody else),
//! so they count in the end. But Bob hears of the owner's before he hears
//! that, and the owner's order counts for more than his own.

#![allow(clippy::unwrap_used)]

use pooch_group::chain::KeyLog;
use pooch_group::{Config, Engine, FORK_WINDOW_MS, GroupKind, Records};
use pooch_sim::{Sim, SimBuilder, SimError, T0};
use pooch_wire::body::{Blob, Body, MlsCommit, MlsOrder, Role};
use pooch_wire::codec::Dec;
use pooch_wire::{EntryId, SignedEntry};

const ALL: [&str; 5] = ["server", "owner", "alice", "bob", "carl"];

fn settle(sim: &mut Sim) {
    sim.run_until_quiet(4000).unwrap();
    sim.check_converged().unwrap();
    sim.check_groups().unwrap();
}

fn general(sim: &Sim) -> GroupKind {
    GroupKind::Channel(sim.channel("general").unwrap())
}

fn chain(sim: &Sim, who: &str) -> Vec<EntryId> {
    sim.engine(who).unwrap().chain(general(sim))
}

fn post(sim: &mut Sim, who: &str, text: &str) {
    match sim.post(who, "general", text) {
        Ok(_) | Err(SimError::Queued(_)) => {}
        Err(e) => panic!("{who}: {e}"),
    }
}

/// Gives `to` all that `from` has of the membership log and the key log.
fn hand_over(sim: &mut Sim, from: &str, to: &str) {
    let keys = sim.store(from).unwrap().key_log();
    for log in [sim.community(), keys] {
        for e in sim.log_entries(from, &log).unwrap() {
            let _ = sim.inject(to, &e);
        }
    }
}

/// The last Commit that `who` proposed for the general channel's slot after
/// `prev`.
fn proposed(sim: &Sim, who: &str, prev: EntryId) -> Option<EntryId> {
    let log = KeyLog::read(sim.store(who).unwrap());
    let me = sim.identity(who).unwrap();
    let mut mine = log.commits.values();
    mine.find(|c| c.author == me && c.prev == Some(prev))
        .map(|c| c.id)
}

/// Each of `texts` is there exactly once for each of `who`.
fn read_once(sim: &Sim, who: &[&str], texts: &[&str]) {
    let log = sim.channel("general").unwrap();
    for w in who {
        let there = sim.texts(w, &log).unwrap();
        for text in texts {
            let n = there.iter().filter(|t| t == text).count();
            assert_eq!(n, 1, "{w}: {text}");
        }
    }
}

/// Bob has made two Commits: `first`, which he follows, and `second`, which
/// builds on it. Bob has followed the second as well if `applied`;
/// otherwise he has only proposed it. The server has both, or only the
/// first without `both`. Bob is about to hear of the owner's.
struct Before {
    sim: Sim,
    first: EntryId,
    second: EntryId,
}

fn before(seed: u64, applied: bool) -> Before {
    before_with(seed, applied, true)
}

fn before_with(seed: u64, applied: bool, both: bool) -> Before {
    let mut sim = SimBuilder::new(seed)
        .mls()
        .member("alice", Role::Member)
        .member("bob", Role::Admin)
        .member("carl", Role::Member)
        .member("dora", Role::Member)
        .member("eve", Role::Member)
        .member("fred", Role::Member)
        .build();
    settle(&mut sim);
    sim.partition(&[&["owner"], &["bob", "alice"], &["server", "carl"]])
        .unwrap();
    let start = chain(&sim, "bob").len();
    sim.ban("owner", "dora").unwrap();
    sim.ban("bob", "eve").unwrap();
    while chain(&sim, "bob").len() == start || chain(&sim, "owner").len() == start {
        sim.step();
    }
    let first = *chain(&sim, "bob").last().unwrap();
    if !both {
        hand_over(&mut sim, "bob", "server");
    }
    post(&mut sim, "bob", "bob, on his own");
    post(&mut sim, "alice", "alice, with bob");
    sim.run(5);
    sim.ban("bob", "fred").unwrap();
    while proposed(&sim, "bob", first).is_none() {
        sim.step();
    }
    let second = proposed(&sim, "bob", first).unwrap();
    if applied {
        while !chain(&sim, "bob").contains(&second) {
            sim.step();
        }
    }
    assert_eq!(chain(&sim, "bob").contains(&second), applied);
    sim.partition(&[&["owner"], &["bob"], &["server", "carl"], &["alice"]])
        .unwrap();
    if both {
        hand_over(&mut sim, "bob", "server");
    }
    Before { sim, first, second }
}

/// Bob hears of the owner's Commit and goes over to it.
fn go_back(b: &mut Before) {
    let owners = *chain(&b.sim, "owner").last().unwrap();
    hand_over(&mut b.sim, "owner", "bob");
    b.sim.step();
    let bobs = chain(&b.sim, "bob");
    assert!(bobs.contains(&owners) && !bobs.contains(&b.first));
}

/// Then the server's order comes, everybody is on Bob's two Commits, and
/// they go on together.
fn all_come_back(b: &mut Before) {
    b.sim.heal();
    settle(&mut b.sim);
    for who in ALL {
        let c = chain(&b.sim, who);
        assert!(c.contains(&b.first) && c.contains(&b.second), "{who}");
    }
    let texts = ALL.map(|who| format!("{who} is here"));
    for (who, text) in ALL.iter().zip(&texts) {
        post(&mut b.sim, who, text);
    }
    settle(&mut b.sim);
    read_once(&b.sim, &ALL, &texts.each_ref().map(String::as_str));
}

const BEFORE: [&str; 2] = ["bob, on his own", "alice, with bob"];

#[test]
fn an_own_commit_that_wins_after_all_is_followed() {
    for (seed, applied) in [(9300, false), (9301, true)] {
        let mut b = before(seed, applied);
        go_back(&mut b);
        all_come_back(&mut b);
        read_once(&b.sim, &ALL, &BEFORE);
    }
}

/// What is set aside on `e`'s disk: the epochs of the Commits, and all of it.
fn aside(e: &Engine) -> Vec<(u64, Vec<u8>)> {
    let records = e.records();
    let mut there = Vec::new();
    for (k, v) in records.iter().filter(|(k, _)| k.starts_with(b"a/")) {
        let mut d = Dec::new(v);
        d.array_of(2).unwrap();
        d.u64().unwrap();
        d.array_of(4).unwrap();
        assert_eq!(k.len(), 2 + 32 + 32);
        let state = [b"b/", &k[2..]].concat();
        let mut all = v.to_vec();
        for (k, v) in records.iter().filter(|(k, _)| k.starts_with(&state)) {
            all.extend([&k[..], v].concat());
        }
        assert!(all.len() > v.len() + 1000);
        there.push((d.u64().unwrap(), all));
    }
    there.sort();
    there
}

fn bobs_aside(b: &Before) -> Vec<(u64, Vec<u8>)> {
    aside(b.sim.engine("bob").unwrap())
}

/// Bob's app is closed and opened again: right after it went back, and once
/// more when it has come back to its first Commit.
#[test]
fn a_restart_in_between_changes_nothing() {
    for (seed, applied) in [(9302, false), (9303, true)] {
        let mut b = before(seed, applied);
        go_back(&mut b);
        for _ in 0..2 {
            b.sim.crash("bob", true).unwrap();
            b.sim.run(5);
            b.sim.restart("bob").unwrap();
            b.sim.run(20);
            assert_eq!(bobs_aside(&b).len(), 1);
        }
        b.sim
            .partition(&[&["server", "bob"], &["owner"], &["alice", "carl"]])
            .unwrap();
        while !chain(&b.sim, "bob").contains(&b.first) {
            b.sim.step();
        }
        b.sim.crash("bob", true).unwrap();
        b.sim.run(5);
        b.sim.restart("bob").unwrap();
        all_come_back(&mut b);
        read_once(&b.sim, &ALL, &BEFORE);
    }
}

/// Bob's app, with a disk of its own: a step is saved whole at its end, or
/// not at all if the app dies before. (That a save writes the changes in one
/// go is tested in `pooch-core/tests/mls_storage.rs`.)
struct App {
    engine: Engine,
    disk: Records,
}

impl App {
    fn start(disk: Records) -> App {
        let engine = Engine::from_records(&disk, Config::default());
        let engine = engine.unwrap().unwrap();
        App { engine, disk }
    }

    fn step(&mut self, sim: &Sim, saves: bool) {
        let key = sim.author("bob").unwrap().key();
        let store = sim.store("bob").unwrap();
        self.engine.step(store, key, T0 + sim.now() * 1000);
        if saves {
            self.disk = self.engine.records();
        }
    }
}

/// The app dies after it went back and before that is saved, or before it
/// has saved that it came back. Its disk is as it was before the step, and
/// the step is made again.
#[test]
fn a_crash_before_it_is_saved_loses_nothing() {
    for (seed, applied) in [(9304, false), (9305, true)] {
        let mut b = before(seed, applied);
        let g = general(&b.sim);
        let mut app = App::start(b.sim.engine("bob").unwrap().records());
        go_back(&mut b);
        for saves in [false, false, true] {
            app = App::start(app.disk);
            assert!(aside(&app.engine).is_empty());
            app.step(&b.sim, saves);
            assert!(!app.engine.chain(g).contains(&b.first));
            assert_eq!(aside(&app.engine).len(), 1);
        }
        // The server has ordered both by now.
        b.sim.run(20);
        hand_over(&mut b.sim, "server", "bob");
        for saves in [false, false, true] {
            app = App::start(app.disk);
            assert_eq!(aside(&app.engine).len(), 1);
            app.step(&b.sim, saves);
            let chain = app.engine.chain(g);
            assert!(chain.ends_with(&[b.first, b.second]));
            assert_eq!(app.engine.epoch(g), Some(chain.len() as u64));
            assert!(aside(&app.engine).is_empty());
            // (Then the file is written anew, without it.)
            assert!(app.engine.take_forgot_key());
        }
    }
}

/// The copy from before Bob's second Commit is older than 72 hours when he
/// goes back: it is kept for another 72 from then on.
#[test]
fn however_long_ago_it_was_made() {
    let mut b = before(9314, true);
    b.sim.skip_clock(FORK_WINDOW_MS + 60_000);
    b.sim.run(5);
    go_back(&mut b);
    b.sim.skip_clock(FORK_WINDOW_MS / 2);
    b.sim.run(5);
    all_come_back(&mut b);
    read_once(&b.sim, &ALL, &BEFORE);
}

/// What is set aside is there for 72 hours and then gone: at once if the app
/// runs, and ten minutes later if the clock has just leapt. It holds no
/// private key of a key package.
#[test]
fn what_is_set_aside_is_gone_in_time() {
    let mut b = before(9306, false);
    go_back(&mut b);
    let there = bobs_aside(&b);
    assert_eq!(there.len(), 1);
    let records = b.sim.engine("bob").unwrap().records();
    let mut d = Dec::new(&records[&b"p"[..]]);
    let privates = d
        .list(|d| {
            d.array_of(4)?;
            d.bytes()?;
            let private = d.bytes()?.to_vec();
            d.bytes()?;
            d.u64()?;
            Ok(private)
        })
        .unwrap();
    assert!(!privates.is_empty());
    for private in &privates {
        assert!(has_key(&records[&b"p"[..]], private), "a bad search");
        assert!(!has_key(&there[0].1, private));
    }
    b.sim.pass_time(FORK_WINDOW_MS - 60_000);
    b.sim.run(30);
    assert!(bobs_aside(&b) == there);
    b.sim.skip_clock(60_000);
    b.sim.run(1);
    assert!(bobs_aside(&b).is_empty());
}

/// Whether `data` has the key `private`, as it is or the way openmls's
/// values are stored (JSON: a list of numbers).
fn has_key(data: &[u8], private: &[u8]) -> bool {
    let list: Vec<String> = private.iter().map(u8::to_string).collect();
    let list = list.join(",").into_bytes();
    let has = |x: &[u8]| data.windows(x.len()).any(|w| w == x);
    has(private) || has(&list)
}

/// Bob writes on the owner's side as well, before everybody is on his:
/// all of it is read once, by everybody.
#[test]
fn what_is_written_meanwhile_is_read_once() {
    for (seed, applied) in [(9307, false), (9308, true)] {
        let mut b = before(seed, applied);
        if applied {
            post(&mut b.sim, "bob", "bob, after his second");
        }
        b.sim
            .partition(&[&["owner", "bob"], &["server", "carl"], &["alice"]])
            .unwrap();
        go_back(&mut b);
        for (who, text) in [("bob", "bob, with the owner"), ("owner", "the owner")] {
            post(&mut b.sim, who, text);
        }
        post(&mut b.sim, "alice", "alice, alone");
        post(&mut b.sim, "carl", "carl, with the server");
        b.sim.run(60);
        read_once(
            &b.sim,
            &["bob", "owner"],
            &["bob, with the owner", "the owner"],
        );
        all_come_back(&mut b);
        let mut texts = BEFORE.to_vec();
        texts.extend([
            "bob, with the owner",
            "the owner",
            "alice, alone",
            "carl, with the server",
        ]);
        if applied {
            texts.push("bob, after his second");
        }
        read_once(&b.sim, &ALL, &texts);
        // And when the secrets of the side that lost are gone.
        b.sim.skip_clock(FORK_WINDOW_MS + 60_000);
        settle(&mut b.sim);
        read_once(&b.sim, &ALL, &texts);
    }
}

/// The server has only the first of Bob's Commits. When his app is back
/// there, at once or after a while, it doesn't make another for the next
/// slot: the one that it has published may still be ordered, and it can
/// hold only one. (After a while it is Bob's turn to order it.)
#[test]
fn it_goes_on_with_the_commit_it_had_made() {
    for (seed, away) in [(9309, 0), (9316, 30)] {
        let mut b = before_with(seed, false, false);
        go_back(&mut b);
        b.sim.run(away);
        b.sim
            .partition(&[&["server", "bob"], &["owner"], &["alice", "carl"]])
            .unwrap();
        while !chain(&b.sim, "bob").contains(&b.first) {
            b.sim.step();
        }
        b.sim.run(100);
        all_come_back(&mut b);
        let log = KeyLog::read(b.sim.store("server").unwrap());
        let bob = b.sim.identity("bob").unwrap();
        let his = log.commits.values();
        let his = his.filter(|c| c.author == bob && c.prev == Some(b.first));
        assert_eq!(his.count(), 1);
    }
}

/// Bob's app has made many Commits when it has to go back. It sets aside
/// four, those for the earliest slots: it comes past them first.
#[test]
fn no_more_than_four_are_set_aside() {
    let more = ["p0", "p1", "p2", "p3", "p4", "p5"];
    let mut sim = more
        .iter()
        .fold(SimBuilder::new(9310).mls(), |b, p| {
            b.member(p, Role::Member)
        })
        .member("bob", Role::Admin)
        .build();
    settle(&mut sim);
    let start = chain(&sim, "bob").len();
    sim.partition(&[&["owner"], &["bob"], &["server"]]).unwrap();
    sim.ban("owner", "p0").unwrap();
    sim.run(30);
    for (i, p) in more.iter().enumerate() {
        sim.ban("bob", p).unwrap();
        while chain(&sim, "bob").len() == start + i {
            sim.step();
        }
    }
    let his = chain(&sim, "bob");
    hand_over(&mut sim, "owner", "bob");
    sim.step();
    assert!(!chain(&sim, "bob").contains(&his[start]));
    let there = aside(sim.engine("bob").unwrap());
    let epochs: Vec<u64> = there.iter().map(|(e, _)| *e).collect();
    let first = start as u64 + 1;
    assert_eq!(epochs, [first, first + 1, first + 2, first + 3]);
}

/// How long the owner's app is with the server in [`given_up`].
const GIVEN_UP_S: u64 = 40;

/// The owner's app has taken Eve out with a Commit that waits to be ordered,
/// and only Bob has it. Then the app's log is lost, and comes back from the
/// server, which knows of neither the ban nor the Commit. So the Commit
/// looks wrong, nothing seems to be missing, and the app gives it up. In
/// the end it is alone.
fn given_up(seed: u64) -> (Sim, EntryId, EntryId) {
    let mut sim = SimBuilder::new(seed)
        .mls()
        .member("alice", Role::Member)
        .member("bob", Role::Admin)
        .member("eve", Role::Member)
        .member("fred", Role::Member)
        .build();
    settle(&mut sim);
    let last = *chain(&sim, "owner").last().unwrap();
    let old: Vec<_> = {
        let store = sim.store("owner").unwrap();
        let logs = [sim.community(), store.key_log()];
        logs.iter()
            .flat_map(|log| sim.log_entries("owner", log).unwrap())
            .collect()
    };
    sim.partition(&[&["owner"], &["bob"], &["server", "alice", "eve", "fred"]])
        .unwrap();
    sim.ban("owner", "eve").unwrap();
    while proposed(&sim, "owner", last).is_none() {
        sim.step();
    }
    let owners = proposed(&sim, "owner", last).unwrap();
    assert!(!chain(&sim, "owner").contains(&owners));
    hand_over(&mut sim, "owner", "bob");
    sim.crash("owner", false).unwrap();
    sim.partition(&[&["bob"], &["owner", "server", "alice", "eve", "fred"]])
        .unwrap();
    sim.restart("owner").unwrap();
    for e in &old {
        let _ = sim.inject("owner", e);
    }
    sim.run(GIVEN_UP_S);
    assert_eq!(chain(&sim, "owner").last(), Some(&last));
    let apart: [&[&str]; 3] = [&["owner"], &["bob"], &["server", "alice", "eve", "fred"]];
    sim.partition(&apart).unwrap();
    (sim, last, owners)
}

#[test]
fn a_commit_given_up_too_early_is_followed_too() {
    let (mut sim, _, owners) = given_up(9312);
    sim.heal();
    settle(&mut sim);
    assert!(chain(&sim, "server").contains(&owners));
    post(&mut sim, "owner", "still here");
    settle(&mut sim);
    let left = ["server", "owner", "alice", "bob"];
    read_once(&sim, &left, &["still here"]);
}

/// Alice publishes the Commit that the owner's app has given up under her own
/// name. That is wrong for everybody, so the owner's app must not take up
/// what it has set aside for it, and wait: it makes the next Commit.
#[test]
fn a_copy_of_a_commit_given_up_holds_up_nothing() {
    let (mut sim, last, owners) = given_up(9317);
    let entry = sim.store("bob").unwrap().get(&owners).cloned().unwrap();
    let body = Body::decode(entry.entry().kind, &entry.entry().body).unwrap();
    let copy = sim.key_entry("alice", &body).unwrap();
    let copy = sim.store("alice").unwrap().get(&copy).cloned().unwrap();
    sim.inject("owner", &copy).unwrap();
    sim.ban("owner", "fred").unwrap();
    sim.run(100);
    let next = proposed(&sim, "owner", last);
    assert!(next.is_some_and(|c| c != owners));
}

/// `body`, for the slot after `prev`, signed as `who`'s app would if it knew
/// only `heads` of the membership log: what a thief of the device can do.
fn signed_again(
    sim: &mut Sim,
    who: &str,
    commit: &EntryId,
    from: &str,
    prev: EntryId,
    heads: &[EntryId],
) -> SignedEntry {
    let entry = sim.store(from).unwrap().get(commit).cloned().unwrap();
    let body = Body::decode(entry.entry().kind, &entry.entry().body).unwrap();
    let Body::MlsCommit(body) = body else {
        unreachable!()
    };
    let prev = Some(prev);
    let body = Body::MlsCommit(MlsCommit { prev, ..body });
    let store = sim.store(who).unwrap();
    let (c, keys) = (store.community(), store.key_log());
    let parents = store.heads(&keys);
    let author = sim.author_mut(who).unwrap();
    author.sign(c, keys, &body, &parents, heads, T0)
}

/// Somebody has Bob's device key, and signs the Commit that Bob's app has set
/// aside once more: the same bytes, for the same epoch, but after the
/// owner's Commit. What is set aside belongs to another branch. With it
/// Bob's app couldn't follow anybody any more.
#[test]
fn the_same_bytes_for_another_slot_are_not_taken_up() {
    let mut b = before(9320, false);
    go_back(&mut b);
    let owners = *chain(&b.sim, "owner").last().unwrap();
    assert_eq!(chain(&b.sim, "bob").last(), Some(&owners));
    let kept = bobs_aside(&b);
    let heads = b.sim.store("bob").unwrap().heads(&b.sim.community());
    // (Bob has a next one of his own, and the lower ID has its turn first.)
    while proposed(&b.sim, "bob", owners).is_none() {
        b.sim.step();
    }
    let his = proposed(&b.sim, "bob", owners).unwrap();
    let copy = loop {
        let copy = signed_again(&mut b.sim, "bob", &b.second, "bob", owners, &heads);
        if copy.id() < his {
            break copy;
        }
    };
    b.sim.inject("bob", &copy).unwrap();
    // (Long enough for him to order one of them, alone as he is.)
    b.sim.run(30);
    assert!(bobs_aside(&b) == kept, "it is taken up in the wrong place");
    b.sim
        .partition(&[&["owner", "bob"], &["server", "carl"], &["alice"]])
        .unwrap();
    b.sim.ban("owner", "fred").unwrap();
    b.sim.run(60);
    let theirs = chain(&b.sim, "owner");
    assert_ne!(theirs.last(), Some(&owners), "there is a next one");
    assert_eq!(chain(&b.sim, "bob"), theirs);
    post(&mut b.sim, "owner", "after the thief");
    b.sim.run(20);
    read_once(&b.sim, &["owner", "bob"], &["after the thief"]);
}

/// Other bytes for the right slot, signed with the key of the device: what it
/// has set aside is for its own.
#[test]
fn other_bytes_for_the_same_slot_take_up_nothing() {
    let (mut sim, _, owners) = given_up(9323);
    let kept = aside(sim.engine("owner").unwrap());
    assert_eq!(kept.len(), 1);
    let entry = sim.store("bob").unwrap().get(&owners).cloned().unwrap();
    let body = Body::decode(entry.entry().kind, &entry.entry().body).unwrap();
    let Body::MlsCommit(mut body) = body else {
        unreachable!()
    };
    let Blob::Inline(bytes) = &mut body.commit else {
        unreachable!()
    };
    *bytes.last_mut().unwrap() ^= 1;
    let copy = sim.key_entry("owner", &Body::MlsCommit(body)).unwrap();
    sim.run(30);
    assert!(sim.store("owner").unwrap().get(&copy).is_some());
    assert!(aside(sim.engine("owner").unwrap()) == kept);
}

/// The same for the right slot, but as if the owner's app knew nothing of the
/// community. That is wrong for everybody, ordered or not, so the app
/// doesn't wait for it: it makes the next Commit.
#[test]
fn a_commit_given_up_that_was_signed_again_wrongly_holds_up_nothing() {
    for (seed, ordered) in [(9321, false), (9322, true)] {
        let (mut sim, last, owners) = given_up(seed);
        let genesis = sim.genesis().id();
        let copy = signed_again(&mut sim, "owner", &owners, "bob", last, &[genesis]);
        sim.inject("owner", &copy).unwrap();
        if ordered {
            let Body::MlsCommit(c) = Body::decode(copy.entry().kind, &copy.entry().body).unwrap()
            else {
                unreachable!()
            };
            let order = Body::MlsOrder(MlsOrder {
                group: c.group,
                epoch: c.epoch,
                commit: copy.id(),
            });
            sim.key_entry("owner", &order).unwrap();
        }
        sim.ban("owner", "fred").unwrap();
        sim.run(100);
        let log = KeyLog::read(sim.store("owner").unwrap());
        let mut next = log.commits.values().filter(|c| c.prev == Some(last));
        assert!(next.any(|c| c.id != copy.id()), "ordered: {ordered}");
    }
}

const YEAR: u64 = 365 * 24 * 3_600_000;

/// How many copies for going back `e` has on the disk.
fn copies(e: &Engine) -> usize {
    let records = e.records();
    let mut keys = records.keys().filter(|k| k.starts_with(b"g/"));
    keys.by_ref()
        .filter(|k| k[34..].starts_with(b"/n/"))
        .count()
}

/// The clock of Bob's computer is a year ahead when his app goes back, and
/// right again afterwards. What it keeps for a while goes as soon as
/// otherwise, and not in a year.
#[test]
fn a_clock_that_was_ahead_keeps_nothing_longer() {
    let mut b = before(9323, false);
    let mut e = Engine::from_records(&b.sim.engine("bob").unwrap().records(), Config::default())
        .unwrap()
        .unwrap();
    hand_over(&mut b.sim, "owner", "bob");
    let key = b.sim.author("bob").unwrap().key();
    let store = b.sim.store("bob").unwrap();
    let now = T0 + b.sim.now() * 1000;
    e.step(store, key, now + YEAR);
    assert_eq!(aside(&e).len(), 1);
    assert_eq!(e.secret_count().1, 1, "of the branch that Bob left");
    e.step(store, key, now);
    e.step(store, key, now + FORK_WINDOW_MS - 2 * BELIEVED);
    e.step(store, key, now + FORK_WINDOW_MS - BELIEVED);
    assert_eq!(aside(&e).len(), 1, "not too early either");
    e.step(store, key, now + FORK_WINDOW_MS - 1000);
    e.step(store, key, now + FORK_WINDOW_MS - 1000 + BELIEVED);
    assert!(aside(&e).is_empty());
    // (He wrote something there, so these stay for four weeks.)
    e.step(store, key, now + 28 * 24 * 3_600_000);
    e.step(store, key, now + 28 * 24 * 3_600_000 + BELIEVED);
    assert_eq!(e.secret_count().1, 0);
}

/// How long an app waits before it believes a clock that leapt ahead.
const BELIEVED: u64 = 10 * 60_000;

/// Bob's app has just gone back: what it set aside, the secret of the branch
/// that it left and its copies are there. Then its clock shows each of
/// `clock` (ms from now), with a start of the app after each if `restarts`.
/// All must still be there. It goes when 72 hours have passed.
fn nothing_goes_too_early(seed: u64, clock: &[i64], restarts: bool) {
    let mut b = before(seed, false);
    let load = |r: &Records| {
        let e = Engine::from_records(r, Config::default());
        e.unwrap().unwrap()
    };
    let mut e = load(&b.sim.engine("bob").unwrap().records());
    hand_over(&mut b.sim, "owner", "bob");
    let key = b.sim.author("bob").unwrap().key();
    let store = b.sim.store("bob").unwrap();
    let now = T0 + b.sim.now() * 1000;
    e.step(store, key, now);
    let there = |e: &Engine| (aside(e).len(), e.secret_count().1, copies(e));
    let first = there(&e);
    assert!(first.0 == 1 && first.1 == 1 && first.2 > 0, "{first:?}");
    for ms in clock {
        if restarts {
            e = load(&e.records());
        }
        e.step(store, key, now.saturating_add_signed(*ms));
        assert_eq!(there(&e), first, "{clock:?}, at {ms}");
    }
    if restarts {
        e = load(&e.records());
    }
    e.step(store, key, now + FORK_WINDOW_MS - 1000);
    assert_eq!(there(&e), first, "{clock:?}, before the 72 hours are over");
    e.step(store, key, now + FORK_WINDOW_MS);
    e.step(store, key, now + FORK_WINDOW_MS + BELIEVED);
    assert!(aside(&e).is_empty(), "{clock:?}, afterwards");
    // (He wrote something there, so these stay for four weeks.)
    e.step(store, key, now + 28 * 24 * 3_600_000);
    e.step(store, key, now + 28 * 24 * 3_600_000 + BELIEVED);
    assert_eq!(e.secret_count().1, 0, "{clock:?}, afterwards");
}

/// The computer starts with a clock that is years behind, and is put right a
/// moment later, or after some days.
#[test]
fn a_clock_that_was_behind_deletes_nothing() {
    let long = -10 * YEAR as i64;
    let day = 24 * 3_600_000;
    for (seed, restarts) in [(9330, false), (9331, true)] {
        nothing_goes_too_early(seed, &[long, 1000], restarts);
        let days: Vec<i64> = (0..=40).map(|h| long + h * day / 20).collect();
        let days = [&days[..], &[2 * day, 2 * day + BELIEVED as i64]].concat();
        nothing_goes_too_early(seed, &days, restarts);
    }
}

/// It is a year ahead for a moment.
#[test]
fn a_clock_that_is_ahead_for_a_moment_deletes_nothing() {
    let long = YEAR as i64;
    for (seed, restarts) in [(9332, false), (9333, true)] {
        nothing_goes_too_early(seed, &[long, 1000], restarts);
        nothing_goes_too_early(seed, &[long, long + 60_000, 61_000], restarts);
    }
}

/// It jumps to and fro.
#[test]
fn a_clock_that_jumps_to_and_fro_deletes_nothing() {
    let (long, min) = (YEAR as i64, 60_000);
    let mut clock = Vec::new();
    for i in 0..30 {
        clock.extend([i * min, -long * (1 + i % 3), i * min + 9000, long, -long]);
        clock.extend([-long + 20 * min, -2 * long, i * min + 20_000]);
    }
    for (seed, restarts) in [(9334, false), (9335, true)] {
        nothing_goes_too_early(seed, &clock, restarts);
    }
}

/// It was ahead for long when the app went back, then right, then behind for
/// a moment. What was kept since then doesn't go because of that either, and
/// is gone when 72 hours have passed since the clock was right.
#[test]
fn a_clock_that_was_ahead_and_then_behind_deletes_nothing() {
    for restarts in [false, true] {
        let mut b = before(9336, false);
        let load = |r: &Records| {
            let e = Engine::from_records(r, Config::default());
            e.unwrap().unwrap()
        };
        let mut e = load(&b.sim.engine("bob").unwrap().records());
        hand_over(&mut b.sim, "owner", "bob");
        let key = b.sim.author("bob").unwrap().key();
        let store = b.sim.store("bob").unwrap();
        let now = T0 + b.sim.now() * 1000;
        let min = 60_000;
        for at in [
            now + YEAR,
            now + YEAR + BELIEVED,
            now,
            now + BELIEVED,
            now - 10 * YEAR,
            now - 10 * YEAR + BELIEVED,
            now + 30 * min,
            now + 45 * min,
        ] {
            e.step(store, key, at);
            assert_eq!(aside(&e).len(), 1, "restarts: {restarts}");
            if restarts {
                e = load(&e.records());
            }
        }
        e.step(store, key, now + FORK_WINDOW_MS + BELIEVED);
        e.step(store, key, now + FORK_WINDOW_MS + 2 * BELIEVED);
        assert!(aside(&e).is_empty(), "restarts: {restarts}");
    }
}

/// Bob's app goes back most of an hour after its last save, and is closed.
/// When it is opened the clock is behind for a moment. The app still knows
/// when it went back.
#[test]
fn when_it_was_is_saved_with_what_is_kept() {
    let mut b = before(9342, false);
    let load = |r: &Records| {
        let e = Engine::from_records(r, Config::default());
        e.unwrap().unwrap()
    };
    let mut e = load(&b.sim.engine("bob").unwrap().records());
    let now = T0 + b.sim.now() * 1000;
    let step = |b: &Before, e: &mut Engine, at: u64| {
        let key = b.sim.author("bob").unwrap().key();
        e.step(b.sim.store("bob").unwrap(), key, at);
    };
    for i in 0..5 {
        step(&b, &mut e, now + i * BELIEVED);
    }
    hand_over(&mut b.sim, "owner", "bob");
    let back = now + 5 * BELIEVED;
    step(&b, &mut e, back);
    assert_eq!(aside(&e).len(), 1);
    e = load(&e.records());
    for at in [
        now - YEAR,
        back + 1000,
        back + FORK_WINDOW_MS - BELIEVED - 60_000,
        back + FORK_WINDOW_MS - 60_000,
    ] {
        step(&b, &mut e, at);
        assert_eq!(aside(&e).len(), 1);
    }
}

/// Bob opens his app for a moment once a day only. So its clock leaps each
/// time, and what is kept for 72 hours goes all the same.
#[test]
fn an_app_that_is_open_for_a_moment_a_day_deletes_too() {
    let mut b = before(9337, false);
    go_back(&mut b);
    let mut records = b.sim.engine("bob").unwrap().records();
    let key = b.sim.author("bob").unwrap().key();
    let store = b.sim.store("bob").unwrap();
    let now = T0 + b.sim.now() * 1000;
    for day in 1..=4 {
        let e = Engine::from_records(&records, Config::default());
        let mut e = e.unwrap().unwrap();
        e.step(store, key, now + day * 25 * 3_600_000);
        e.step(store, key, now + day * 25 * 3_600_000 + 60_000);
        records = e.records();
    }
    let e = Engine::from_records(&records, Config::default());
    assert!(aside(&e.unwrap().unwrap()).is_empty());
}

/// Copies from before each Commit: neither a clock that is behind for a
/// moment nor one that is ahead makes them go.
#[test]
fn old_copies_do_not_go_too_early_either() {
    for (seed, wrong) in [(9338, -10 * YEAR as i64), (9339, YEAR as i64)] {
        let mut b = before(seed, true);
        b.sim.heal();
        settle(&mut b.sim);
        let kept = |b: &Before| copies(b.sim.engine("carl").unwrap());
        let first = kept(&b);
        assert!(first > 0);
        for ms in [wrong, 0, wrong, 0] {
            b.sim.set_clock_ahead("carl", ms).unwrap();
            b.sim.run(5);
            assert_eq!(kept(&b), first, "{wrong}");
        }
        b.sim.pass_time(FORK_WINDOW_MS);
        b.sim.run(5);
        assert_eq!(kept(&b), 0, "{wrong}");
    }
}

/// Bob is alone, and his clock is a year ahead for a moment: when his app
/// begins to wait for whoever comes before him, or when it makes a Commit.
/// Once the clock is right, he waits some seconds and not a year, and the
/// keys are renewed a week later.
#[test]
fn a_clock_that_was_ahead_holds_up_nothing() {
    for (seed, whole) in [(9341, true), (9340, false)] {
        let mut sim = SimBuilder::new(seed)
            .mls()
            .member("alice", Role::Member)
            .member("bob", Role::Admin)
            .member("eve", Role::Member)
            .build();
        settle(&mut sim);
        sim.partition(&[&["owner", "server", "alice", "eve"], &["bob"]])
            .unwrap();
        let start = chain(&sim, "bob").len();
        sim.set_clock_ahead("bob", YEAR as i64).unwrap();
        sim.ban("bob", "eve").unwrap();
        sim.run(2);
        assert_eq!(chain(&sim, "bob").len(), start);
        while whole && chain(&sim, "bob").len() == start {
            sim.step();
        }
        sim.set_clock_ahead("bob", 0).unwrap();
        sim.run(60);
        assert_eq!(chain(&sim, "bob").len(), start + 1, "whole: {whole}");
        sim.pass_time(8 * 24 * 3_600_000);
        sim.run(60);
        assert_eq!(chain(&sim, "bob").len(), start + 2, "whole: {whole}");
    }
}

/// The same for the copies from before each Commit, which every app has.
#[test]
fn old_copies_go_in_time_although_the_clock_was_ahead() {
    let mut b = before(9324, true);
    b.sim.set_clock_ahead("carl", YEAR as i64).unwrap();
    b.sim.heal();
    settle(&mut b.sim);
    let kept = |b: &Before| copies(b.sim.engine("carl").unwrap());
    assert!(kept(&b) > 0);
    b.sim.set_clock_ahead("carl", 0).unwrap();
    b.sim.run(5);
    assert!(kept(&b) > 0, "not at once");
    b.sim.pass_time(FORK_WINDOW_MS);
    b.sim.run(5);
    assert_eq!(kept(&b), 0);
}

/// Going back deletes copies, and it can leave more to save than fits into
/// one transaction: the file is written anew.
#[test]
fn going_back_writes_the_file_anew() {
    let mut b = before(9325, false);
    let mut app = App::start(b.sim.engine("bob").unwrap().records());
    app.engine.take_forgot_key();
    hand_over(&mut b.sim, "owner", "bob");
    app.step(&b.sim, true);
    assert!(!app.engine.chain(general(&b.sim)).contains(&b.first));
    assert!(app.engine.take_forgot_key());
}

/// Bob's computer was off for a month. What is set aside goes ten minutes
/// after his app is opened: its clock may be wrong and be put right.
#[test]
fn what_is_set_aside_goes_soon_after_a_closed_app_starts() {
    let mut b = before(9326, false);
    go_back(&mut b);
    assert_eq!(bobs_aside(&b).len(), 1);
    let records = b.sim.engine("bob").unwrap().records();
    let mut e = Engine::from_records(&records, Config::default())
        .unwrap()
        .unwrap();
    assert_eq!(aside(&e).len(), 1);
    let key = b.sim.author("bob").unwrap().key();
    let store = b.sim.store("bob").unwrap();
    let start = T0 + b.sim.now() * 1000 + 30 * 24 * 3_600_000;
    e.step(store, key, start);
    e.take_forgot_key();
    e.step(store, key, start + 9 * 60_000);
    assert_eq!(aside(&e).len(), 1);
    e.step(store, key, start + 10 * 60_000);
    assert!(aside(&e).is_empty());
    assert!(e.take_forgot_key());
}

/// When only what is set aside goes, and no other copy with it, the file is
/// written anew too: otherwise the old value would stay in it.
#[test]
fn the_file_is_written_anew_when_it_goes() {
    let (sim, _, _) = given_up(9315);
    let saved = sim.saved_engine("owner").unwrap();
    let mut e = sim.load_engine(&saved).unwrap();
    let key = sim.author("owner").unwrap().key();
    let store = sim.store("owner").unwrap();
    // (It was given up in that time. All else is older.)
    let now = T0 + sim.now() * 1000 + FORK_WINDOW_MS;
    e.step(store, key, now - (GIVEN_UP_S + 1) * 1000 - BELIEVED);
    e.step(store, key, now - (GIVEN_UP_S + 1) * 1000);
    e.take_forgot_key();
    assert_eq!(aside(&e).len(), 1);
    e.step(store, key, now);
    assert!(aside(&e).is_empty());
    assert!(e.take_forgot_key());
}

/// The owner's app has given up a Commit that Bob has, and makes another for
/// the same slot meanwhile. Bob's order for the first comes, and then the
/// server's for the second.
#[test]
fn of_two_commits_for_one_slot_either_may_win() {
    let (mut sim, last, first) = given_up(9313);
    assert_eq!(chain(&sim, "bob").last(), Some(&first));
    sim.ban("owner", "fred").unwrap();
    while proposed(&sim, "owner", last).is_none() {
        sim.step();
    }
    let second = proposed(&sim, "owner", last).unwrap();
    assert_ne!(first, second);
    hand_over(&mut sim, "owner", "server");
    hand_over(&mut sim, "bob", "owner");
    sim.step();
    assert_eq!(chain(&sim, "owner").last(), Some(&first));
    sim.heal();
    settle(&mut sim);
    assert!(chain(&sim, "owner").contains(&second));
    post(&mut sim, "owner", "still here");
    settle(&mut sim);
    let left = ["server", "owner", "alice", "bob"];
    read_once(&sim, &left, &["still here"]);
}

/// Dave came in with a Commit of Bob's, and has made one himself since. So
/// his app has nothing to go back to when the owner's counts for a moment:
/// it leaves the group, and joins the owner's. Then Bob's wins after all.
#[test]
fn somebody_who_has_just_come_in_finds_back_too() {
    let mut sim = SimBuilder::new(9311)
        .mls()
        .member("bob", Role::Admin)
        .member("dave", Role::Admin)
        .member("eve", Role::Member)
        .pending("dave")
        .build();
    settle(&mut sim);
    let start = chain(&sim, "bob").len();
    let apart: [&[&str]; 3] = [&["owner"], &["bob", "dave"], &["server"]];
    sim.partition(&apart).unwrap();
    sim.add_member("owner", "dave").unwrap();
    sim.set_role("owner", "dave", Role::Admin).unwrap();
    // (Bob hears of it before the owner's app has made its Commit.)
    hand_over(&mut sim, "owner", "bob");
    while chain(&sim, "dave").len() == start {
        sim.step();
    }
    let first = *chain(&sim, "dave").last().unwrap();
    assert_eq!(
        proposed(&sim, "bob", chain(&sim, "bob")[start - 1]),
        Some(first)
    );
    sim.crash("bob", true).unwrap();
    sim.ban("dave", "eve").unwrap();
    while proposed(&sim, "dave", first).is_none() {
        sim.step();
    }
    let second = proposed(&sim, "dave", first).unwrap();
    hand_over(&mut sim, "dave", "server");
    hand_over(&mut sim, "owner", "dave");
    sim.step();
    let owners = *chain(&sim, "owner").last().unwrap();
    assert!(chain(&sim, "dave").contains(&owners));
    sim.heal();
    sim.restart("bob").unwrap();
    settle(&mut sim);
    let c = chain(&sim, "dave");
    assert!(c.contains(&first) && c.contains(&second));
    let all = ["server", "owner", "bob", "dave"];
    post(&mut sim, "dave", "here again");
    settle(&mut sim);
    read_once(&sim, &all, &["here again"]);
}
