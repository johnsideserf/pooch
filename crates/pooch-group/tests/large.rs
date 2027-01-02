//! What an app has to save in a large community when it goes back in all its
//! channels at once. The owner's app was alone for some weeks and renewed
//! the keys of every channel each week. The server did so too, and its
//! Commits count.
#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use pooch_crypto::{PublicKey, SigningKey};
use pooch_group::blob::MOST_BYTES;
use pooch_group::chain::KeyLog;
use pooch_group::{Config, Engine, GroupKind, HistoryPolicy, Records, key_entry, key_entry_raw};
use pooch_log::CommunityStore;
use pooch_store::{KvOp, KvStore};
use pooch_wire::body::{
    Body, ChannelCreate, CommunityGenesis, CommunityKind, IdentityGenesis, KeyPackageBody,
    MemberAdd, ServerList,
};
use pooch_wire::{Entry, Hash, Kind, SignedEntry};

const WEEK: u64 = 7 * 24 * 3_600_000 + 200_000;
const NOBODYS_CODE: PublicKey = PublicKey([0; 32]);

/// A device with what it holds.
struct App {
    key: SigningKey,
    id: Hash,
    seq: u64,
    store: CommunityStore,
    engine: Engine,
}

fn genesis(key: &SigningKey, ts: u64) -> SignedEntry {
    let body = Body::CommunityGenesis(CommunityGenesis {
        name: "pack".into(),
        community_kind: CommunityKind::Standard,
        expires_at: None,
        recovery: NOBODYS_CODE,
    });
    Entry {
        kind: Kind::COMMUNITY_GENESIS,
        ts,
        body: body.encode(),
        ..Entry::default()
    }
    .sign(key)
}

/// The next entry of the membership log.
fn member_entry(
    store: &CommunityStore,
    key: &SigningKey,
    author: Hash,
    seq: u64,
    body: &Body,
    ts: u64,
) -> SignedEntry {
    let c = store.community();
    Entry {
        community: c,
        log: c,
        kind: body.kind(),
        author,
        seq,
        parents: store.heads(&c),
        ts,
        body: body.encode(),
        ..Entry::default()
    }
    .sign(key)
}

/// The apps of the owner and of the server in a community with `devices`
/// devices, all of them in each of `channels` channels.
fn community(devices: usize, channels: usize, now: u64) -> [App; 2] {
    let mut all = community_of(devices, channels, now, 2).into_iter();
    [all.next().unwrap(), all.next().unwrap()]
}

/// The same with the apps of the first `want` devices: the owner, the server,
/// and ordinary members.
fn community_of(devices: usize, channels: usize, now: u64, want: usize) -> Vec<App> {
    let key = |n: usize| {
        let mut seed = [7; 32];
        seed[..8].copy_from_slice(&n.to_le_bytes());
        SigningKey::from_seed(seed)
    };
    let owner = key(0);
    let first = genesis(&owner, now);
    let me = first.id();
    let mut store = CommunityStore::new(first.bytes()).unwrap();
    let c = store.community();
    let mut seq = 0;
    let mut by_owner = |store: &mut CommunityStore, body: Body| {
        seq += 1;
        let e = member_entry(store, &owner, me, seq, &body, now);
        store.insert_signed(e).unwrap();
    };
    let mut made = Vec::new();
    for n in 1..devices {
        let k = key(n);
        let body = Body::IdentityGenesis(IdentityGenesis::Person {
            recovery: NOBODYS_CODE,
        });
        let e = member_entry(&store, &k, Hash::ZERO, 1, &body, now);
        let id = e.id();
        store.insert_signed(e).unwrap();
        by_owner(&mut store, Body::MemberAdd(MemberAdd { identity: id }));
        made.push((k, id));
    }
    let server = made[0].1;
    let servers = vec![server];
    by_owner(&mut store, Body::ServerList(ServerList { servers }));
    for i in 0..channels {
        let (name, topic) = (format!("channel-{i}"), String::new());
        by_owner(
            &mut store,
            Body::ChannelCreate(ChannelCreate { name, topic }),
        );
    }
    made.insert(0, (owner, me));
    let mut apps = Vec::new();
    for (n, (k, id)) in made.into_iter().enumerate() {
        let mut engine = Engine::new(c, id, &k, Config::default()).unwrap();
        let body = engine.key_package(&k).unwrap();
        let heads = store.heads(&c);
        let e = key_entry_raw(c, &k, id, 500, vec![], heads, &body, now);
        store.insert_signed(e).unwrap();
        if n < want {
            apps.push((k, id, engine));
        }
    }
    let apps = apps.into_iter().map(|(key, id, engine)| App {
        key,
        id,
        seq: 500,
        store: store.clone(),
        engine,
    });
    apps.collect()
}

impl App {
    /// Runs until nobody waits for anybody any more.
    fn run(&mut self, now: u64) {
        for i in 0..12 {
            let now = now + i * 6_000;
            for body in self.engine.step(&self.store, &self.key, now) {
                self.say(&body, now);
            }
        }
    }

    /// Runs at a time when the keys are old. (A leap of the clock is believed
    /// after ten minutes.)
    fn renew(&mut self, now: u64) {
        self.run(now);
        self.run(now + 20 * 60_000);
    }

    fn say(&mut self, body: &Body, now: u64) {
        self.seq += 1;
        let e = key_entry(&self.store, &self.key, self.id, self.seq, body, now);
        self.store.insert_signed(e).unwrap();
    }

    fn hear_all_of(&mut self, other: &App) {
        for e in other.store.key_entries() {
            self.store.insert_signed((*e).clone()).unwrap();
        }
    }
}

fn size(ops: &[KvOp]) -> usize {
    let one = |op: &KvOp| match op {
        KvOp::Put(k, v) => k.len() + v.len(),
        KvOp::Delete(k) | KvOp::DeletePrefix(k) => k.len(),
    };
    ops.iter().map(one).sum()
}

fn total(records: &Records) -> usize {
    records.iter().map(|(k, v)| k.len() + v.len()).sum()
}

/// The owner's app goes back in all channels, and what it has to save then
/// is on the disk afterwards. Prints how much that is and how long it takes.
fn goes_back(devices: usize, channels: usize, weeks: u64) {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let now = u64::try_from(now.as_millis()).unwrap();
    let [mut owner, mut server] = community(devices, channels, now);
    server.run(now);
    owner.hear_all_of(&server);
    owner.run(now + 100_000);
    server.hear_all_of(&owner);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mls.kv");
    let (mut kv, _) = KvStore::open(&path).unwrap();
    kv.commit(owner.engine.take_changes()).unwrap();
    let one = total(kv.map()) / channels;
    for w in 1..=weeks {
        owner.run(now + w * WEEK);
        server.run(now + w * WEEK);
        kv.commit(owner.engine.take_changes()).unwrap();
    }
    let before = total(kv.map());
    owner.hear_all_of(&server);
    owner.engine.take_forgot_key();
    let t = Instant::now();
    let later = now + weeks * WEEK + 100_000;
    owner.engine.step(&owner.store, &owner.key, later);
    let stepped = t.elapsed();
    let ops = owner.engine.take_changes();
    let save = size(&ops);
    let of = |kind: &[u8]| {
        let mut n = BTreeMap::new();
        for op in &ops {
            if let KvOp::Put(k, _) = op {
                *n.entry(k[..k.len().min(2)].to_vec()).or_insert(0) += 1;
            }
        }
        n.get(kind).copied().unwrap_or(0)
    };
    let aside = of(b"a/");
    assert_eq!(aside, channels * usize::try_from(weeks - 1).unwrap().min(4));
    assert!(owner.engine.take_forgot_key());
    let t = Instant::now();
    kv.commit_and_compact(ops).unwrap();
    let saved = t.elapsed();
    let live = kv.map().clone();
    assert!(live == owner.engine.records());
    drop(kv);
    let (kv, repair) = KvStore::open(&path).unwrap();
    assert!(repair.is_none() && *kv.map() == live);
    let mb = |n: usize| n as f64 / f64::from(1 << 20);
    println!(
        "{devices} devices, {channels} channels, {weeks} weeks alone: one group and its copy {:.2} MB, \
         the file {:.0} MB before, one step to go back {stepped:.1?}, {:.0} MB to save, \
         the file anew {:.0} MB in {saved:.1?}",
        mb(one),
        mb(before),
        mb(save),
        mb(total(&live)),
    );
}

/// What the apps of the owner and of the server cost after `weeks` weeks in
/// which the keys of every channel were renewed each week, and everybody
/// published a key package every four weeks: a second in which nothing
/// happens (20 steps), and the step after a new entry of the key log.
fn costs_later(devices: usize, channels: usize, weeks: u64) {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let now = u64::try_from(now.as_millis()).unwrap();
    let [mut owner, mut server] = community(devices, channels, now);
    // As a real server does: it hands older keys to whoever comes in.
    server.engine.set_config(Config {
        history: Some(HistoryPolicy::Everything),
        ..Config::default()
    });
    server.run(now);
    for w in 1..=weeks {
        let now = now + w * WEEK;
        // (Three are enough for a Commit and its order.)
        for i in 0..3 {
            let now = now + i * 20 * 60_000;
            for body in server.engine.step(&server.store, &server.key, now) {
                server.say(&body, now);
            }
        }
        for _ in 0..devices / 4 {
            let key_package = vec![1; 4_500];
            server.say(&Body::KeyPackage(KeyPackageBody { key_package }), now);
        }
    }
    owner.hear_all_of(&server);
    let keys = server.store.key_entries();
    let bytes: usize = keys.iter().map(|e| e.bytes().len()).sum();
    println!(
        "{devices} devices, {channels} channels, {weeks} weeks: {} entries in the key log, {} MB",
        keys.len(),
        bytes >> 20,
    );
    let mut kinds = BTreeMap::new();
    for e in &keys {
        let (n, size) = kinds
            .entry(e.entry().kind.name().unwrap_or("?"))
            .or_insert((0, 0));
        *n += 1;
        *size += e.bytes().len();
    }
    for (kind, (n, size)) in kinds {
        println!("    {kind}: {n}, {:.1} MB", size as f64 / 1e6);
    }
    // (What each step did before it was kept, and more.)
    let t = Instant::now();
    let log = KeyLog::read(&server.store);
    println!(
        "  reading all of it once: {:.1?}, {} Commits",
        t.elapsed(),
        log.commits.len()
    );
    drop(log);
    // (Of the whole process, on Linux.)
    let resident = || {
        let all = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
        let line = all.lines().find_map(|l| l.strip_prefix("VmRSS:"));
        let kb = line.and_then(|l| l.split_whitespace().next()?.parse::<i64>().ok());
        kb.unwrap_or(0) / 1024
    };
    let mut now = now + weeks * WEEK + 3_600_000;
    for (who, app) in [("owner", &mut owner), ("server", &mut server)] {
        let before = resident();
        app.run(now);
        now += 3_600_000;
        app.run(now);
        now += 3_600_000;
        println!(
            "  {who}: keeps {:.1} MB besides the store, {} MB more in memory than before",
            app.engine.held() as f64 / 1e6,
            resident() - before,
        );
        let t = Instant::now();
        for _ in 0..20 {
            now += 50;
            app.engine.step(&app.store, &app.key, now);
        }
        let second = t.elapsed();
        let key_package = vec![1; 4_500];
        app.say(&Body::KeyPackage(KeyPackageBody { key_package }), now);
        let t = Instant::now();
        app.engine.step(&app.store, &app.key, now + 50);
        let after = t.elapsed();
        println!("  {who}: a second {second:.1?}, after a key entry {after:.1?}");
    }
}

#[test]
#[ignore = "a measurement, for a release build"]
fn what_an_honest_community_costs_after_years() {
    for (devices, channels, weeks) in [
        (20, 10, 50),
        (20, 10, 150),
        (20, 30, 150),
        (60, 10, 150),
        (200, 100, 10),
        (200, 100, 20),
    ] {
        costs_later(devices, channels, weeks);
    }
}

/// Somebody in a community with `devices` devices and three channels who was
/// away while the server renewed the keys `weeks` times, and then catches up,
/// and what is on their disk.
fn caught_up(devices: usize, weeks: u64, dir: &std::path::Path) -> (App, App, KvStore, u64) {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let now = u64::try_from(now.as_millis()).unwrap();
    let [mut owner, mut server] = community(devices, 3, now);
    server.run(now);
    owner.hear_all_of(&server);
    owner.run(now + 100_000);
    for w in 1..=weeks {
        server.renew(now + w * WEEK);
    }
    owner.hear_all_of(&server);
    let now = now + weeks * WEEK + 3_600_000;
    owner.run(now);
    let (mut kv, _) = KvStore::open(&dir.join("mls.kv")).unwrap();
    kv.commit(owner.engine.take_changes()).unwrap();
    (owner, server, kv, now)
}

/// The state of a group is mostly public keys. They are stored as bytes, and
/// not as a list of decimal numbers.
#[test]
fn a_stored_group_is_as_large_as_its_keys() {
    let dir = tempfile::tempdir().unwrap();
    let (_, _, kv, _) = caught_up(20, 0, dir.path());
    let one = total(kv.map()) / 3 / 20;
    // (A leaf has 1,344 bytes of keys and signature, and there is about one
    // more key for each leaf in the tree above. As numbers it was 6,200.)
    assert!(one < 4_000, "{one} bytes for each device");
}

/// What an app holds in memory of its groups is what is on its disk, once.
#[test]
fn what_is_on_the_disk_is_in_memory_once() {
    let dir = tempfile::tempdir().unwrap();
    let (owner, _, kv, _) = caught_up(20, 3, dir.path());
    let held = |engine: &Engine, kv: &KvStore| {
        let mut all = engine.addresses();
        all.extend(kv.map().values().map(|v| (v.as_ptr() as usize, v.len())));
        all.values().sum::<usize>()
    };
    let disk = total(kv.map());
    let now = held(&owner.engine, &kv);
    assert!(now < disk + disk / 20, "{now} bytes for {disk} on the disk");
    // And after a start.
    drop(owner);
    let engine = Engine::from_records(kv.map(), Config::default());
    let now = held(&engine.unwrap().unwrap(), &kv);
    assert!(now < disk + disk / 20, "{now} bytes for {disk} on the disk");
}

/// Somebody who was away for ten weeks applies ten Commits in each channel at
/// once. One copy is enough to go back to any of them.
#[test]
fn catching_up_makes_one_copy_of_each_group() {
    let dir = tempfile::tempdir().unwrap();
    let (owner, _, _, _) = caught_up(6, 10, dir.path());
    let view = owner.store.membership();
    for c in view.state().channels.keys() {
        let general = GroupKind::Channel(*c);
        assert!(owner.engine.chain(general).len() > 9);
        assert_eq!(owner.engine.copies(general), [1]);
    }
}

/// The server and the owner's app renewed the keys together for three weeks,
/// and then each alone. Somebody who was away all the time hears the owner's
/// side first, and the server's after it: they go back to a slot that they
/// have no copy for, from an earlier one.
#[test]
fn a_copy_from_before_is_enough_to_go_back() {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let now = u64::try_from(now.as_millis()).unwrap();
    let mut apps = community_of(6, 1, now, 3).into_iter();
    let mut next = || apps.next().unwrap();
    let (mut owner, mut server, mut ann) = (next(), next(), next());
    server.run(now);
    for app in [&mut owner, &mut ann] {
        app.hear_all_of(&server);
        app.run(now + 100_000);
    }
    for w in 1..=3 {
        server.renew(now + w * WEEK);
        owner.hear_all_of(&server);
        owner.run(now + w * WEEK + 3_600_000);
    }
    let general = GroupKind::Channel(
        *server
            .store
            .membership()
            .state()
            .channels
            .keys()
            .next()
            .unwrap(),
    );
    let split = owner.engine.chain(general).len();
    assert_eq!(owner.engine.chain(general), server.engine.chain(general));
    for w in 4..=6 {
        owner.renew(now + w * WEEK);
        server.renew(now + w * WEEK);
    }
    let later = now + 7 * WEEK;
    ann.hear_all_of(&owner);
    ann.run(later);
    assert_eq!(ann.engine.chain(general), owner.engine.chain(general));
    assert_eq!(ann.engine.copies(general), [1]);
    ann.hear_all_of(&server);
    ann.run(later + 100_000);
    let chain = ann.engine.chain(general);
    assert_eq!(chain, server.engine.chain(general));
    assert!(split > 2 && chain.len() > split, "{split}, {}", chain.len());
    assert_eq!(ann.engine.epoch(general), Some(chain.len() as u64));
    assert_eq!(ann.engine.leaves(general), server.engine.leaves(general));
}

/// Going back applies Commits again, and takes the copy from before them
/// again. It holds what a thief with the device could open, so it goes when
/// the first one would have, 72 hours after that was taken.
#[test]
fn going_back_does_not_make_a_copy_younger() {
    const HOUR: u64 = 3_600_000;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let now = u64::try_from(now.as_millis()).unwrap();
    let mut apps = community_of(6, 1, now, 3).into_iter();
    let mut next = || apps.next().unwrap();
    let (mut owner, mut server, mut ann) = (next(), next(), next());
    server.run(now);
    for app in [&mut owner, &mut ann] {
        app.hear_all_of(&server);
        app.run(now + 100_000);
    }
    let channels = server.store.membership().state().channels;
    let general = GroupKind::Channel(*channels.keys().next().unwrap());
    for w in 1..=2 {
        owner.renew(now + w * WEEK);
        server.renew(now + w * WEEK);
    }
    let taken = now + 3 * WEEK;
    ann.hear_all_of(&owner);
    ann.run(taken);
    ann.run(taken + 100_000);
    let copies = ann.engine.copies(general);
    assert_eq!(copies.len(), 1, "{copies:?}");
    for h in 1..=71 {
        ann.run(taken + h * HOUR);
    }
    assert_eq!(ann.engine.copies(general), copies, "nobody has decided");
    ann.hear_all_of(&server);
    ann.run(taken + 71 * HOUR + 100_000);
    assert_eq!(ann.engine.chain(general), server.engine.chain(general));
    // (And one from after the split: that Commit is applied only now.)
    let again = ann.engine.copies(general);
    assert!(again.starts_with(&copies), "{again:?}");
    // (A clock that leaps isn't believed at once.)
    for h in 73..=75 {
        ann.run(taken + h * HOUR);
    }
    let left = ann.engine.copies(general);
    assert!(!left.contains(&copies[0]), "the server decided: {left:?}");
}

/// For each device in each channel a server asks which Commit let it in, to
/// know whether it still needs older keys. It must not open all Welcomes
/// for that at every look: with 200 people in 100 channels they are large,
/// and that is asked 20,000 times.
#[test]
fn a_server_opens_each_welcome_once() {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let now = u64::try_from(now.as_millis()).unwrap();
    let [_, mut server] = community(6, 3, now);
    server.engine.set_config(Config {
        history: Some(HistoryPolicy::Everything),
        ..Config::default()
    });
    server.run(now);
    let (steps, opened) = (server.engine.steps_run(), server.engine.welcomes_opened());
    assert_eq!(opened, 3, "one for each channel");
    server.run(now + 100_000);
    assert!(server.engine.steps_run() > steps);
    assert_eq!(server.engine.welcomes_opened(), opened);
}

/// Whoever joins gets their Welcome at once if it is small. A large one
/// isn't even put together for that.
#[test]
fn only_a_small_welcome_is_handed_out_at_once() {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let now = u64::try_from(now.as_millis()).unwrap();
    for (devices, small) in [(4, true), (20, false)] {
        let [owner, mut server] = community(devices, 1, now);
        server.run(now);
        let mut all = server.store.key_entries().into_iter().map(|e| e.entry());
        let body = all.find_map(|e| match Body::decode(e.kind, &e.body) {
            Ok(Body::KeyPackage(b)) if e.author == owner.id => Some(b.key_package),
            _ => None,
        });
        let welcome = server.engine.welcome_for(&server.store, &body.unwrap());
        assert_eq!(welcome.is_some(), small, "{devices}");
        assert!(welcome.is_none_or(|w| owner.engine.welcome_is_for_me(&w)));
    }
}

/// An app that would make a Commit that is too large to count lets in fewer
/// at once, and the rest with the next ones. (Here the limit is far below
/// the real one, for the app that makes them only.)
#[test]
fn what_would_be_too_large_lets_in_fewer_at_once() {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let now = u64::try_from(now.as_millis()).unwrap();
    for (most_bytes, fewest) in [(MOST_BYTES, 1), (50_000, 3)] {
        let [_, mut server] = community(20, 1, now);
        server.engine.set_config(Config {
            most_bytes,
            ..Config::default()
        });
        server.run(now);
        let view = server.store.membership();
        let channel = *view.state().channels.keys().next().unwrap();
        let general = GroupKind::Channel(channel);
        assert_eq!(server.engine.leaves(general).len(), 20, "{most_bytes}");
        let log = KeyLog::read(&server.store);
        let chain = server.engine.chain(general);
        assert!(chain.len() >= fewest, "{most_bytes}: {}", chain.len());
        for c in &chain {
            let rec = &log.commits[c];
            let whole = rec.commit.size() + rec.welcome.as_ref().map_or(0, |w| w.size());
            assert!(whole <= most_bytes, "{whole} of {most_bytes}");
        }
    }
}

/// If not even one more device fits, an app doesn't try again at every step
/// (with thousands of devices each try takes long), and goes on renewing the
/// keys without it.
#[test]
fn who_cannot_be_let_in_holds_up_nothing() {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let now = u64::try_from(now.as_millis()).unwrap();
    let [_, mut server] = community(20, 1, now);
    server.engine.set_config(Config {
        most_bytes: 30_000,
        ..Config::default()
    });
    for i in 0..4 {
        server.run(now + i * 80_000);
    }
    let view = server.store.membership();
    let channel = *view.state().channels.keys().next().unwrap();
    let general = GroupKind::Channel(channel);
    let inside = server.engine.leaves(general).len();
    assert!((2..20).contains(&inside), "{inside}");
    let rests = |app: &mut App, now: u64| {
        app.engine.step(&app.store, &app.key, now);
        app.engine.step(&app.store, &app.key, now + 50);
        app.engine.was_left_out()
    };
    assert!(rests(&mut server, now + 400_000), "{inside}");
    let before = server.engine.chain(general).len();
    for i in 0..3 {
        server.run(now + WEEK + i * 20 * 60_000);
    }
    assert_eq!(server.engine.chain(general).len(), before + 1, "renewed");
    assert_eq!(server.engine.leaves(general).len(), inside);
}

#[test]
fn going_back_in_all_channels_is_one_save() {
    goes_back(4, 3, 3);
}

/// `cargo test -p pooch-group --release --test large -- --ignored --nocapture`
#[test]
#[ignore = "a measurement, for a release build"]
fn what_a_large_community_has_to_save() {
    for (devices, channels) in [(30, 5), (100, 5), (100, 15), (200, 15)] {
        goes_back(devices, channels, 6);
    }
}
