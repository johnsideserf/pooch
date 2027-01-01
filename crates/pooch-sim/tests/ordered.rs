//! Commits that somebody got ordered although they are worth nothing. They
//! stay in the key log for good, so they must cost next to nothing after
//! each start of an app, whoever ordered them:
//!
//! - the server, in a direct message, where it can't check them: anybody can
//!   have one of their own;
//! - an admin's changed app, as many as it likes, anywhere.
//!
//! In most of these tests Alice's tablet adds a phone, which signs them.
//! Then the tablet is removed by somebody who hadn't heard of the phone, so
//! that it never was a device of hers.

#![allow(clippy::unwrap_used)]

use pooch_group::{Config, Engine, GroupKind};
use pooch_log::CommunityStore;
use pooch_sim::{Author, Sim, SimBuilder, T0};
use pooch_wire::body::{
    Blob, Body, ChannelSet, DeviceChange, KeyBlob, KeyPackageBody, Message, MlsCommit, MlsOrder,
    Role,
};
use pooch_wire::{EntryId, Kind, SignedEntry};

fn settle(sim: &mut Sim) {
    sim.run_until_quiet(4000).unwrap();
    sim.check_converged().unwrap();
    sim.check_groups().unwrap();
}

/// What sort of Commits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Junk {
    /// The phone's, for the direct message of Alice and Carl, each for the
    /// slot after the one before: whoever isn't in it can't tell that they
    /// are wrong.
    Dm,
    /// The phone's, for the next slot of #general.
    Channel,
    /// Alice's own for the next slot of #general. She is in it, and only
    /// what they do is wrong: they put Carl out.
    Signed,
    /// The same for #den, putting Bob out.
    SignedDen,
    /// The phone's, for the next slot of #den, which Carl and Dave can't
    /// read. They cite states of the community without the phone: they
    /// never were allowed.
    Never,
    /// The same, but each says in its bytes that it is for another epoch:
    /// everybody can see that.
    Blunt,
}

impl Junk {
    fn is_alices(self) -> bool {
        matches!(self, Junk::Signed | Junk::SignedDen)
    }
}

struct Pack {
    sim: Sim,
    /// What everybody has. (Only this store: the simulator's own ones have
    /// nothing of all this.)
    store: CommunityStore,
    /// What the simulator had, with a longer membership log.
    base: CommunityStore,
    kind: GroupKind,
    /// The Commits and the orders for them, oldest first.
    junk: Vec<SignedEntry>,
    /// The tablet's removal, which hasn't seen the phone.
    remove: SignedEntry,
}

/// `n` such Commits, ordered by `by`, and `long` entries in the membership
/// log. Each cites other entries of that, so each is about another state of
/// the community.
fn pack(what: Junk, by: &str, n: usize, long: usize) -> Pack {
    let mut sim = SimBuilder::new(9400)
        .mls()
        .member("alice", Role::Member)
        .device("tablet", "alice")
        .member("bob", Role::Admin)
        .member("carl", Role::Member)
        .member("dave", Role::Member)
        .channel("general")
        .channel("den")
        .build();
    settle(&mut sim);
    let few: &[&str] = &["owner", "alice", "bob"];
    sim.restrict("owner", "den", Some(few)).unwrap();
    let dm = sim.open_dm("alice", &["carl"]).unwrap();
    settle(&mut sim);
    let channel = |name: &str| GroupKind::Channel(sim.channel(name).unwrap());
    let (kind, out): (_, &[&str]) = match what {
        Junk::Dm => (GroupKind::Dm(dm), &[]),
        Junk::Channel => (channel("general"), &[]),
        Junk::Signed => (channel("general"), &["carl"]),
        Junk::SignedDen => (channel("den"), &["bob"]),
        Junk::Never | Junk::Blunt => (channel("den"), &[]),
    };
    let mut store = sim.store("server").unwrap().clone();
    let (c, keys) = (store.community(), store.key_log());
    let before = store.heads(&c);
    let phone = pooch_sim::key_from("9400/phone");
    let device = phone.public();
    let mut phone = Author::new_device(phone, sim.identity("alice").unwrap());
    let add = Body::DeviceAdd(DeviceChange { device });
    let tablet = sim.author_mut("tablet").unwrap();
    let mut add = tablet.membership(&store, &add, T0);
    if what == Junk::Never {
        // Nothing that could be cited knows of it.
        grow(&mut sim, &mut store, long - 2);
        let device = Body::DeviceAdd(DeviceChange { device });
        let tablet = sim.author_mut("tablet").unwrap();
        add = tablet.membership(&store, &device, T0);
    }
    store.insert_signed(add.clone()).unwrap();
    grow(&mut sim, &mut store, long - 1);
    let base = store.clone();

    let template = sim.rogue_commit("alice", kind, out, None).unwrap();
    let Body::MlsCommit(template) = template else {
        unreachable!()
    };
    let older = store.display_order(&c).unwrap().into_iter().rev();
    let older: Vec<EntryId> = older.filter(|e| *e != add.id()).collect();
    let mut pairs = (2..older.len()).flat_map(|i| (1..i).map(move |j| (i, j)));
    let mut junk: Vec<SignedEntry> = Vec::new();
    let mut last = None;
    for k in 0..n {
        let (i, j) = pairs.next().unwrap();
        // (The newest always: a Commit has to know what the one before it
        // knew.)
        let mut heads = vec![older[0], older[i], older[j]];
        if !what.is_alices() && !matches!(what, Junk::Never | Junk::Blunt) {
            heads.push(add.id());
        }
        heads.sort();
        let mut commit = template.clone();
        if what == Junk::Dm && last.is_some() {
            commit = for_epoch(&template, template.epoch + k as u64);
            commit.prev = last;
        }
        if what == Junk::Blunt {
            commit.commit = for_epoch(&template, template.epoch + 1).commit;
        }
        let (group, epoch) = (commit.group, commit.epoch);
        let parents = store.heads(&keys);
        let body = Body::MlsCommit(commit);
        let author = match what {
            _ if what.is_alices() => sim.author_mut("alice").unwrap(),
            _ => &mut phone,
        };
        let e = author.sign(c, keys, &body, &parents, &heads, T0);
        last = Some(e.id());
        let order = Body::MlsOrder(MlsOrder {
            group,
            epoch,
            commit: e.id(),
        });
        store.insert_signed(e.clone()).unwrap();
        let order = sim.author_mut(by).unwrap().key_entry(&store, &order, T0);
        store.insert_signed(order.clone()).unwrap();
        junk.extend([e, order]);
    }
    let device = sim.author("tablet").unwrap().key().public();
    let remove = Body::DeviceRemove(DeviceChange { device });
    let alice = sim.author_mut("alice").unwrap();
    let remove = alice.sign(c, c, &remove, &before, &[], T0);
    store.insert_signed(remove.clone()).unwrap();
    for e in junk.iter().step_by(2) {
        let counts = store.status(&e.id()).unwrap().is_accepted();
        assert_eq!(counts, what.is_alices());
    }
    Pack {
        sim,
        store,
        base,
        kind,
        junk,
        remove,
    }
}

/// Entries by the owner until `store` has `n` in its membership log.
fn grow(sim: &mut Sim, store: &mut CommunityStore, n: usize) {
    let channel = sim.channel("general").unwrap();
    let owner = sim.author_mut("owner").unwrap();
    while store.membership().entries().len() < n {
        let name = Some(format!("general {}", store.membership().entries().len()));
        let body = Body::ChannelSet(ChannelSet {
            channel,
            name,
            topic: None,
        });
        let e = owner.membership(store, &body, T0);
        store.insert_signed(e).unwrap();
    }
}

/// The same Commit, saying that it is for `epoch`: version and format (2
/// bytes each), the group's ID with its length, then the epoch.
fn for_epoch(c: &MlsCommit, epoch: u64) -> MlsCommit {
    let Blob::Inline(mut bytes) = c.commit.clone() else {
        unreachable!()
    };
    let at = 4 + 1 + 32;
    assert_eq!(bytes[at..at + 8], c.epoch.to_be_bytes());
    bytes[at..at + 8].copy_from_slice(&epoch.to_be_bytes());
    MlsCommit {
        epoch,
        commit: Blob::Inline(bytes),
        ..c.clone()
    }
}

impl Pack {
    /// `who`'s engine, just started from what was on the disk.
    fn load(&self, who: &str) -> Engine {
        let saved = self.sim.saved_engine(who).unwrap();
        self.sim.load_engine(&saved).unwrap()
    }

    fn step(&self, who: &str, e: &mut Engine, store: &CommunityStore) -> Vec<Body> {
        self.step_at(who, e, store, T0 + self.sim.now() * 1000)
    }

    fn step_at(&self, who: &str, e: &mut Engine, store: &CommunityStore, now: u64) -> Vec<Body> {
        e.step(store, self.sim.author(who).unwrap().key(), now)
    }

    /// Steps `e` once a second until it has nothing left to do, and stores
    /// what it says. (The tablet's removal is there, so somebody takes it
    /// out of the groups.) Returns what time it is then.
    fn rest(&mut self, who: &str, e: &mut Engine, store: &mut CommunityStore) -> u64 {
        let mut now = T0 + self.sim.now() * 1000;
        let mut idle = 0;
        while idle < 30 {
            now += 1000;
            let before = states(e, store);
            e.take_dirty();
            let said = self.step_at(who, e, store, now);
            let more = !said.is_empty() || e.take_dirty() || states(e, store) > before;
            idle = if more { 0 } else { idle + 1 };
            for b in said {
                let author = self.sim.author_mut(who).unwrap();
                let b = author.key_entry(store, &b, now);
                store.insert_signed(b).unwrap();
            }
        }
        now
    }

    /// A new message of the owner's in #general.
    fn message(&mut self, now: u64) -> SignedEntry {
        let mut owner = self.load("owner");
        self.step("owner", &mut owner, &self.base);
        let general = self.sim.channel("general").unwrap();
        let text = Body::Message(Message {
            text: "hello".into(),
            ..Message::default()
        });
        let author = self.sim.author_mut("owner").unwrap();
        let sealed = author.sealed(&owner, &self.base, general, &text, now);
        sealed.unwrap()
    }

    /// Steps `e` until it is through with the junk. Returns how many steps
    /// it took, and the most old states of the community that it worked out
    /// in one of them.
    fn work_off(&self, who: &str, e: &mut Engine, store: &CommunityStore) -> (usize, usize) {
        let (mut steps, mut most) = (0, 0);
        let mut before = states(e, store);
        loop {
            self.step(who, e, store);
            steps += 1;
            let now = states(e, store);
            if now == before {
                return (steps, most);
            }
            most = most.max(now - before);
            before = now;
        }
    }
}

/// How many old states of the community were worked out.
fn states(e: &Engine, store: &CommunityStore) -> usize {
    usize::try_from(e.states_worked_out()).unwrap() + store.old_states()
}

const KINDS: [(Junk, &str); 5] = [
    (Junk::Dm, "server"),
    (Junk::Dm, "bob"),
    (Junk::Channel, "bob"),
    (Junk::Signed, "bob"),
    (Junk::Never, "bob"),
];

/// A Commit that never was allowed is in nobody's chain, also not for those
/// who aren't in the group and can't check more than that. The next person
/// who is let in would start on a wrong branch.
#[test]
fn whoever_never_was_allowed_is_in_no_chain() {
    let p = pack(Junk::Never, "bob", 20, 60);
    for who in ["dave", "owner", "server"] {
        let mut e = p.load(who);
        p.work_off(who, &mut e, &p.base);
        let before = e.chain(p.kind);
        assert!(!before.is_empty());
        p.work_off(who, &mut e, &p.store);
        assert_eq!(e.chain(p.kind), before, "{who}");
    }
}

/// Dave's app has made the group of #den itself when it was open to him, but
/// somebody else's first Commit counts, and that doesn't let him in. So he
/// is outside, and has to judge the junk like others who are, although he
/// has a group.
#[test]
fn who_lost_the_first_slot_judges_like_others() {
    let p = pack(Junk::Never, "bob", 20, 60);
    let mut e = p.load("dave");
    p.work_off("dave", &mut e, &p.store);
    let others = e.chain(p.kind);

    // What there was before the first Commit.
    let (c, keys) = (p.base.community(), p.base.key_log());
    let mut early = CommunityStore::new(p.base.get(&c).unwrap().bytes()).unwrap();
    for id in p.base.display_order(&c).unwrap() {
        let x = p.base.get(&id).unwrap();
        if id != c {
            early.insert_signed(x.clone()).unwrap();
        }
        let body = Body::decode(x.entry().kind, &x.entry().body).unwrap();
        if matches!(body, Body::ChannelCreate(b) if b.name == "den") {
            break;
        }
    }
    for id in p.base.display_order(&keys).unwrap() {
        let x = p.base.get(&id).unwrap();
        // (Without those that build on a Commit.)
        if x.entry().kind == Kind::KEY_PACKAGE {
            let _ = early.insert_signed(x.clone());
        }
    }
    let dave = p.sim.author("dave").unwrap();
    let mut e = Engine::new(c, dave.id(), dave.key(), Config::default()).unwrap();
    let g = p.kind.group_ref(&c);
    let now = T0 + p.sim.now() * 1000;
    let made = (0..100).any(|s| {
        let out = e.step(&early, dave.key(), now + s * 1000);
        out.iter()
            .any(|b| matches!(b, Body::MlsCommit(b) if b.group == g))
    });
    assert!(made);
    for _ in 0..10 {
        e.step(&p.store, dave.key(), now + 100_000);
    }
    assert_eq!(e.chain(p.kind), others);
}

/// Working out an old state of the community takes about as long as opening
/// it. An app does that for a few such Commits at a time, so that it goes on
/// answering, and never again once it has: not after a start either.
#[test]
fn ordered_junk_is_looked_at_in_turns_and_once() {
    for (what, by) in KINDS {
        let p = pack(what, by, 60, 100);
        for who in ["dave", "owner", "server"] {
            let mut e = p.load(who);
            // (A copy of a store has forgotten what it had worked out.)
            let store = p.store.clone();
            let (_, most) = p.work_off(who, &mut e, &store);
            assert!(most <= 8, "{what:?} by {by}, {who}: {most} in one step");
            let chain = e.chain(p.kind);
            let mut e = p.sim.load_engine(&e.encode().unwrap()).unwrap();
            let store = p.store.clone();
            let again = p.work_off(who, &mut e, &store);
            assert_eq!(again, (1, 0), "{what:?} by {by}, {who}, after a start");
            assert_eq!(e.chain(p.kind), chain);
        }
    }
}

/// Those that can be seen to be wrong without an old state cost a
/// millisecond each, and more in a large group: not all in one step either.
#[test]
fn what_is_easily_seen_to_be_wrong_has_its_turn_too() {
    for (what, who) in [
        (Junk::Channel, "dave"),
        (Junk::Channel, "server"),
        // (He isn't in that group.)
        (Junk::Blunt, "dave"),
    ] {
        let p = pack(what, "bob", 150, 60);
        let mut e = p.load(who);
        p.work_off(who, &mut e, &p.base);
        let found = |e: &Engine| {
            let records = e.records();
            let known = |k: &&Vec<u8>| k.starts_with(b"i/") || k.starts_with(b"l/");
            records.keys().filter(known).count()
        };
        let start = found(&e);
        for steps in 1..=3 {
            let before = found(&e);
            p.step(who, &mut e, &p.store);
            let now = found(&e) - before;
            assert!(now <= 64, "{what:?}, {who}: {now} in one step");
            assert_eq!(found(&e) == start + 150, steps == 3, "{what:?}, {who}");
        }
        // Then it is through.
        p.step(who, &mut e, &p.store);
        let general = GroupKind::Channel(p.sim.channel("general").unwrap());
        assert!(!e.chain(general).is_empty() && !e.chain(p.kind).is_empty());
    }
}

/// Ten Commits of 12 MB each, all made of the same 20 kB. To see that they
/// are wrong each has to be put together once, and that isn't all in one
/// step. Nor is any put together again, also after a start.
#[test]
fn large_junk_has_its_turn_too() {
    for who in ["dave", "server"] {
        let mut p = pack(Junk::Channel, "bob", 1, 20);
        let mut e = p.load(who);
        let mut store = p.base.clone();
        p.work_off(who, &mut e, &store);
        let junk = p.junk[0].entry();
        let Body::MlsCommit(template) = Body::decode(junk.kind, &junk.body).unwrap() else {
            unreachable!()
        };
        let piece = KeyBlob {
            data: vec![7; 20_000],
        };
        let names = Blob::Parts(vec![piece.address(); 600]);
        let mut bodies = vec![Body::KeyBlob(piece)];
        for n in 0..10 {
            bodies.push(Body::MlsCommit(MlsCommit {
                commit: names.clone(),
                welcome: Some(Blob::Inline(vec![n])),
                ..template.clone()
            }));
        }
        for b in &bodies {
            let alice = p.sim.author_mut("alice").unwrap();
            let c = alice.key_entry(&store, b, T0);
            store.insert_signed(c.clone()).unwrap();
            if let Body::MlsCommit(b) = b {
                let order = Body::MlsOrder(MlsOrder {
                    group: b.group,
                    epoch: b.epoch,
                    commit: c.id(),
                });
                let bob = p.sim.author_mut("bob").unwrap();
                let order = bob.key_entry(&store, &order, T0);
                store.insert_signed(order).unwrap();
            }
        }
        let start = e.commits_read();
        for _ in 0..20 {
            let before = e.commits_read();
            p.step(who, &mut e, &store);
            let now = e.commits_read() - before;
            assert!(now <= 1, "{who}: {now} in one step");
        }
        assert_eq!(e.commits_read() - start, 10, "{who}");
        let mut e = p.sim.load_engine(&e.encode().unwrap()).unwrap();
        for _ in 0..5 {
            p.step(who, &mut e, &store);
        }
        assert_eq!(e.commits_read(), 0, "{who}, after a start");
    }
}

/// The server orders too what only an admin had ordered. Each order is signed
/// and saved, so it isn't thousands at once.
#[test]
fn the_server_confirms_in_turns() {
    let p = pack(Junk::Dm, "bob", 150, 60);
    let mut e = p.load("server");
    let mut all = 0;
    for _ in 0..40 {
        let new = p.step("server", &mut e, &p.store).into_iter();
        let new = new.filter(|b| matches!(b, Body::MlsOrder(_))).count();
        assert!(new <= 64, "{new} in one step");
        all += new;
    }
    assert_eq!(all, 150);
}

/// While an app works off the junk in one channel, a real Commit in another
/// has its turn soon, whichever of the two comes first. Here the server
/// orders one that takes out the tablet.
#[test]
fn junk_in_one_channel_holds_up_no_other() {
    for (junk, other) in [(Junk::Signed, "den"), (Junk::SignedDen, "general")] {
        let mut p = pack(junk, "bob", 200, 60);
        let kind = GroupKind::Channel(p.sim.channel(other).unwrap());
        let body = p.sim.rogue_commit("owner", kind, &["tablet"], None);
        let owner = p.sim.author_mut("owner").unwrap();
        let real = owner.key_entry(&p.store, &body.unwrap(), T0);
        p.store.insert_signed(real.clone()).unwrap();
        let mut e = p.load("server");
        let mut orders = Vec::new();
        for _ in 0..2 {
            let before = states(&e, &p.store);
            orders.extend(p.step("server", &mut e, &p.store));
            let now = states(&e, &p.store) - before;
            // (One more for the other channel.)
            assert!(now <= 9, "{junk:?}: {now} in one step");
        }
        let is = |b: &Body| matches!(b, Body::MlsOrder(o) if o.commit == real.id());
        assert!(orders.iter().any(is), "{junk:?}: {orders:?}");
    }
}

/// An app takes 20 steps a second. Once it is through with the junk they
/// must not read the key log again, or an old one keeps a processor core
/// busy for good. Nearly all of them are left out: whatever only waits for
/// time to pass is looked at once a second.
#[test]
fn when_nothing_happens_nothing_is_read() {
    for (what, by, who) in [
        (Junk::Dm, "server", "dave"),
        (Junk::Dm, "server", "carl"),
        (Junk::Dm, "server", "server"),
        (Junk::SignedDen, "bob", "dave"),
        (Junk::SignedDen, "bob", "owner"),
        (Junk::SignedDen, "bob", "server"),
    ] {
        let mut p = pack(what, by, 30, 60);
        let mut e = p.load(who);
        let mut store = p.store.clone();
        let mut now = p.rest(who, &mut e, &mut store);
        let (read, steps) = (e.entries_read(), e.steps_run());
        for _ in 0..100 {
            now += 50;
            p.step_at(who, &mut e, &store, now);
        }
        assert_eq!(e.entries_read() - read, 0, "{what:?}, {who}");
        assert_eq!(e.steps_run() - steps, 5, "{what:?}, {who}");
    }
}

/// With all the junk there, something new costs no more than itself: a
/// message nothing at all, and an entry of the key log is read alone.
#[test]
fn something_new_is_read_alone() {
    for who in ["dave", "owner", "server"] {
        let mut p = pack(Junk::SignedDen, "bob", 30, 60);
        let mut e = p.load(who);
        let mut store = p.store.clone();
        let now = p.rest(who, &mut e, &mut store);
        let (read, steps) = (e.entries_read(), e.steps_run());
        let message = p.message(now);
        store.insert_signed(message).unwrap();
        p.step_at(who, &mut e, &store, now + 50);
        assert_eq!((e.entries_read(), e.steps_run()), (read, steps), "{who}");
        let owner = p.sim.author_mut("owner").unwrap();
        let package = Body::KeyPackage(KeyPackageBody {
            key_package: vec![1; 1_500],
        });
        let package = owner.key_entry(&store, &package, now);
        store.insert_signed(package).unwrap();
        p.step_at(who, &mut e, &store, now + 50);
        assert_eq!(e.entries_read() - read, 1, "{who}");
        assert_eq!(e.steps_run() - steps, 1, "{who}");
    }
}

/// What can change something for an app that has nothing to do is looked at
/// at once: entries of the two logs, another store, whether anything is
/// missing here, and the settings. And the clock may go back. After a save
/// that failed the next step must not be left out either: with it goes the
/// next try.
#[test]
fn what_is_new_is_looked_at_at_once() {
    let mut p = pack(Junk::SignedDen, "bob", 4, 20);
    for what in 0..8 {
        let mut e = p.load("dave");
        let mut store = p.store.clone();
        let now = p.rest("dave", &mut e, &mut store);
        let mut at = now + 50;
        p.step_at("dave", &mut e, &store, at);
        assert!(e.was_left_out());
        let steps = e.steps_run();
        let channel = p.sim.channel("general").unwrap();
        let owner = p.sim.author_mut("owner").unwrap();
        match what {
            0 => {
                let b = Body::KeyPackage(KeyPackageBody {
                    key_package: vec![1],
                });
                let b = owner.key_entry(&store, &b, now);
                store.insert_signed(b).unwrap();
            }
            1 => {
                let name = Some("other".into());
                let b = Body::ChannelSet(ChannelSet {
                    channel,
                    name,
                    topic: None,
                });
                let b = owner.membership(&store, &b, now);
                store.insert_signed(b).unwrap();
            }
            2 => store = store.clone(),
            3 => e.nothing_missing(true, at),
            4 => e.set_config(Config::default()),
            5 => at = now - 1000,
            6 => e.save_failed(),
            _ => drop(e.key_package(p.sim.author("dave").unwrap().key()).unwrap()),
        }
        p.step_at("dave", &mut e, &store, at);
        assert!(!e.was_left_out(), "{what}");
        assert_eq!(e.steps_run(), steps + 1, "{what}");
    }
}

/// While there is more to do, no step is left out, or an app would need a
/// second for each few looks.
#[test]
fn whoever_is_not_through_does_not_rest() {
    for (what, by) in KINDS {
        let mut p = pack(what, by, 60, 60);
        for who in ["dave", "owner", "server"] {
            let mut e = p.load(who);
            let mut store = p.store.clone();
            let now = T0 + p.sim.now() * 1000;
            let mut before = 0;
            let mut steps = 0;
            loop {
                let said = p.step_at(who, &mut e, &store, now);
                if e.was_left_out() {
                    break;
                }
                steps += 1;
                assert!(steps < 200, "{what:?}, {who}: never through");
                before = states(&e, &store);
                let author = p.sim.author_mut(who).unwrap();
                for b in said {
                    let b = author.key_entry(&store, &b, now);
                    store.insert_signed(b).unwrap();
                }
            }
            // And nothing was left to do: another look finds nothing.
            let saved = e.encode().unwrap();
            let store = store.clone();
            let said = p.step_at(who, &mut e, &store, now);
            assert!(!e.was_left_out());
            assert!(said.is_empty(), "{what:?}, {who}: {said:?}");
            assert!(saved == e.encode().unwrap(), "{what:?}, {who}");
            assert_eq!(states(&e, &store), before, "{what:?}, {who}");
        }
    }
}

/// Whether the junk is there before the removal or comes after it, all at
/// once or bit by bit, before a start or after: an app ends on the same
/// chain.
#[test]
fn the_order_of_arrival_changes_nothing() {
    for (what, by) in KINDS {
        let p = pack(what, by, 30, 60);
        for who in ["dave", "owner", "server", "carl"] {
            let mut ends = Vec::new();
            for (early, bits) in [(false, 60), (false, 7), (true, 60), (true, 7)] {
                let mut store = p.base.clone();
                let mut e = p.load(who);
                p.work_off(who, &mut e, &store);
                if early {
                    store.insert_signed(p.remove.clone()).unwrap();
                }
                for some in p.junk.chunks(bits) {
                    for x in some {
                        store.insert_signed(x.clone()).unwrap();
                    }
                    p.step(who, &mut e, &store);
                    e = p.sim.load_engine(&e.encode().unwrap()).unwrap();
                }
                store.insert_signed(p.remove.clone()).unwrap();
                p.work_off(who, &mut e, &store);
                ends.push(e.chain(p.kind));
            }
            let first = ends[0].clone();
            assert!(ends.iter().all(|c| *c == first), "{what:?} by {by}, {who}");
        }
    }
}

/// A real Commit that comes after the junk has its turn, and nobody who
/// isn't in the direct message has to do without the others.
#[test]
fn a_real_commit_does_not_wait_for_good() {
    // (The last kind doesn't get past a server's door.)
    for (what, by) in &KINDS[..4] {
        let (what, by) = (*what, *by);
        let mut p = pack(what, by, 60, 100);
        let c = p.store.community();
        let mut all: Vec<EntryId> = p.store.display_order(&c).unwrap();
        all.extend(p.store.display_order(&p.store.key_log()).unwrap());
        for id in all {
            let e = p.store.get(&id).unwrap();
            for who in ["server", "owner", "alice", "bob", "carl", "dave"] {
                p.sim.inject(who, e).unwrap();
            }
        }
        p.sim.ban("owner", "dave").unwrap();
        p.sim.run(100);
        let general = GroupKind::Channel(p.sim.channel("general").unwrap());
        let _ = p.sim.post("carl", "general", "without dave");
        p.sim.run(20);
        for who in ["server", "owner", "alice", "bob"] {
            let e = p.sim.engine(who).unwrap();
            // The owner, the server, Alice, Bob and Carl: the tablet is out.
            assert_eq!(e.leaves(general).len(), 5, "{what:?} by {by}, {who}");
            let log = p.sim.channel("general").unwrap();
            let there = p.sim.texts(who, &log).unwrap();
            assert_eq!(there, ["without dave"], "{what:?} by {by}, {who}");
        }
    }
}

/// The first server is away. Bob, an admin with a changed app, has ordered a
/// junk Commit, and everybody knows that it is wrong. Then Ann, an admin too,
/// orders the real one, and is no admin any more later. So nobody's order
/// for it counts, and somebody has to give another, junk or not: nobody
/// could write otherwise until the server is back.
#[test]
fn a_lost_order_is_given_again_although_there_is_junk() {
    for junk in [false, true] {
        let mut sim = SimBuilder::new(9410)
            .mls()
            .member("bob", Role::Admin)
            .member("ann", Role::Admin)
            .member("carl", Role::Member)
            .member("dora", Role::Member)
            .channel("general")
            .build();
        settle(&mut sim);
        let general = GroupKind::Channel(sim.channel("general").unwrap());
        sim.partition(&[&["owner"], &["bob"], &["ann", "carl"], &["server", "dora"]])
            .unwrap();
        if junk {
            let body = sim.rogue_commit("bob", general, &["carl"], None).unwrap();
            let Body::MlsCommit(c) = &body else {
                unreachable!()
            };
            let (group, epoch) = (c.group, c.epoch);
            let commit = sim.key_entry("bob", &body).unwrap();
            let order = Body::MlsOrder(MlsOrder {
                group,
                epoch,
                commit,
            });
            let order = sim.key_entry("bob", &order).unwrap();
            for id in [commit, order] {
                let e = sim.store("bob").unwrap().get(&id).cloned().unwrap();
                for who in ["owner", "ann", "carl"] {
                    sim.inject(who, &e).unwrap();
                }
            }
        }
        sim.crash("bob", true).unwrap();
        sim.run(5);
        let start = sim.engine("ann").unwrap().chain(general).len();
        sim.crash("owner", true).unwrap();
        sim.ban("ann", "dora").unwrap();
        while sim.engine("ann").unwrap().chain(general).len() == start {
            sim.step();
        }
        let real = sim.engine("ann").unwrap().chain(general);
        sim.restart("owner").unwrap();
        sim.partition(&[&["owner", "ann", "carl"], &["bob"], &["server", "dora"]])
            .unwrap();
        sim.run(20);
        assert_eq!(sim.engine("owner").unwrap().chain(general), real);
        sim.set_role("owner", "ann", Role::Member).unwrap();
        sim.run(100);
        for who in ["owner", "ann", "carl"] {
            let now = sim.engine(who).unwrap().chain(general);
            assert!(now.starts_with(&real), "junk: {junk}, {who}: {}", now.len());
        }
        let _ = sim.post("carl", "general", "here");
        sim.run(20);
        let log = sim.channel("general").unwrap();
        assert_eq!(sim.texts("owner", &log).unwrap(), ["here"], "junk: {junk}");
    }
}

/// What an app costs once it is through with the junk: a second in which
/// nothing happens (it takes 20 steps), and the step after a new message, a
/// new entry of the key log and a new one of the membership log.
///
/// `cargo test -p pooch-sim --release --test ordered what_an_app_costs -- --ignored --nocapture`
#[test]
#[ignore = "a measurement, for a release build"]
fn what_an_app_costs_when_nothing_happens() {
    for (what, by, who) in [
        (Junk::Dm, "server", ["dave", "carl", "server"]),
        (Junk::SignedDen, "bob", ["dave", "owner", "server"]),
    ] {
        for n in [0, 700, 5_000] {
            let mut p = pack(what, by, n, 2_000);
            for who in who {
                let mut e = p.load(who);
                // (Without the comparison that the simulator asks for.)
                e.set_config(Config::default());
                let mut store = p.store.clone();
                let mut now = p.rest(who, &mut e, &mut store);
                let t = std::time::Instant::now();
                for _ in 0..20 {
                    now += 50;
                    p.step_at(who, &mut e, &store, now);
                }
                let second = t.elapsed();
                let general = p.sim.channel("general").unwrap();
                let message = p.message(now);
                let author = p.sim.author_mut("owner").unwrap();
                let package = Body::KeyPackage(KeyPackageBody {
                    key_package: vec![1; 1_500],
                });
                let package = author.key_entry(&store, &package, now);
                let name = Body::ChannelSet(ChannelSet {
                    channel: general,
                    name: Some("other".into()),
                    topic: None,
                });
                let name = author.membership(&store, &name, now);
                let mut took = Vec::new();
                for new in [message, package, name] {
                    store.insert_signed(new).unwrap();
                    store.membership();
                    now += 50;
                    let t = std::time::Instant::now();
                    p.step_at(who, &mut e, &store, now);
                    took.push(t.elapsed());
                }
                println!(
                    "{what:?}, {n} ordered by {by}, {who}: a second {second:.1?}, after a message {:.1?}, a key entry {:.1?}, a membership entry {:.1?}",
                    took[0], took[1], took[2],
                );
            }
        }
    }
}

/// How long the steps of an app take after a start, with 700 and 5,000 such
/// Commits and 2,000 entries in the membership log.
/// `cargo test -p pooch-sim --release --test ordered -- --ignored --nocapture`
#[test]
#[ignore = "a measurement, for a release build"]
fn time_of_a_start_with_ordered_junk() {
    for (what, by) in &KINDS[..4] {
        let (what, by) = (*what, *by);
        for n in [0, 700, 5_000] {
            let p = pack(what, by, n, 2_000);
            for who in ["dave", "server"] {
                println!("{what:?}, {n} ordered by {by}, seen by {who}:");
                let mut e = p.load(who);
                for start in ["first", "second"] {
                    let store = p.store.clone();
                    let mut took = Vec::new();
                    let mut before = 0;
                    e.set_config(Config::default());
                    e.take_dirty();
                    loop {
                        let t = std::time::Instant::now();
                        p.step(who, &mut e, &store);
                        took.push(t.elapsed());
                        let now = states(&e, &store);
                        if !e.take_dirty() && now == before && took.len() > 3 {
                            break;
                        }
                        before = now;
                        // (Before the fix that would take half an hour.)
                        let all: std::time::Duration = took.iter().sum();
                        if all.as_secs() >= 60 {
                            print!("  (not through)");
                            break;
                        }
                    }
                    let all: std::time::Duration = took.iter().sum();
                    println!(
                        "  {start} start: first step {:.1?}, slowest {:.1?}, {} steps in {all:.1?}, the last {:.1?}, {before} old states",
                        took[0],
                        took.iter().max().unwrap(),
                        took.len(),
                        took.last().unwrap(),
                    );
                    e = p.sim.load_engine(&e.encode().unwrap()).unwrap();
                }
            }
        }
    }
}
