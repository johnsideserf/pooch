//! What one more change to a community costs once its membership log is long,
//! whatever shape somebody gave it. Every device works the log out again
//! with each change, so this is what a hostile member can cost everybody,
//! for good.
//!
//! ```text
//! cargo test -p pooch-log --release --locked --test long_membership -- \
//!     --ignored --nocapture
//! ```
//!
//! `POOCH_LONG=2000,20000` picks the lengths, `POOCH_SHAPE=names` the shapes
//! whose names contain that.

#![allow(clippy::unwrap_used)]

use std::collections::HashMap;
use std::time::{Duration, Instant};

use pooch_crypto::{PublicKey, SigningKey};
use pooch_log::CommunityStore;
use pooch_wire::body::*;
use pooch_wire::{Entry, EntryId, Hash, IdentityId, Kind, SignedEntry};

/// Whoever signs: a device and its identity.
struct Who {
    key: SigningKey,
    id: IdentityId,
}

impl Who {
    fn with(&self, key: SigningKey) -> Who {
        Who { key, id: self.id }
    }
}

fn key(kind: u8, n: usize) -> SigningKey {
    let mut seed = [kind; 32];
    seed[..8].copy_from_slice(&(n as u64).to_le_bytes());
    SigningKey::from_seed(seed)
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

/// A log being written.
struct Log {
    entries: Vec<SignedEntry>,
    community: Hash,
    seq: HashMap<PublicKey, u64>,
}

impl Log {
    fn new() -> (Log, Who) {
        let founder = key(1, 0);
        let g = Entry {
            kind: Kind::COMMUNITY_GENESIS,
            body: Body::CommunityGenesis(CommunityGenesis {
                name: "pack".into(),
                community_kind: CommunityKind::Standard,
                expires_at: None,
                recovery: key(2, 0).public(),
            })
            .encode(),
            ..Entry::default()
        }
        .sign(&founder);
        let id = g.id();
        let log = Log {
            entries: vec![g],
            community: id,
            seq: HashMap::new(),
        };
        (log, Who { key: founder, id })
    }

    fn sign(&mut self, who: &Who, body: &Body, on: &[EntryId]) -> SignedEntry {
        let seq = self.seq.entry(who.key.public()).or_insert(0);
        *seq += 1;
        Entry {
            community: self.community,
            log: self.community,
            kind: body.kind(),
            author: who.id,
            seq: *seq,
            parents: on.to_vec(),
            body: body.encode(),
            ..Entry::default()
        }
        .sign(&who.key)
    }

    fn write(&mut self, who: &Who, body: Body, on: &[EntryId]) -> EntryId {
        let e = self.sign(who, &body, on);
        self.entries.push(e);
        self.entries[self.entries.len() - 1].id()
    }

    fn last(&self) -> EntryId {
        self.entries[self.entries.len() - 1].id()
    }

    fn identity(&mut self, key: SigningKey, of: Option<IdentityId>, on: &[EntryId]) -> Who {
        let genesis = match of {
            Some(of) => IdentityGenesis::Agent { of },
            None => {
                let mut seed = key.public().0;
                seed[0] ^= 1;
                let recovery = SigningKey::from_seed(seed).public();
                IdentityGenesis::Person { recovery }
            }
        };
        let nobody = Who {
            key,
            id: Hash::ZERO,
        };
        let id = self.write(&nobody, Body::IdentityGenesis(genesis), on);
        Who { id, ..nobody }
    }

    fn joined(&mut self, by: &Who, n: usize) -> Who {
        let who = self.identity(key(3, n), None, &[self.last()]);
        self.write(by, add(&who), &[who.id]);
        who
    }

    /// Somebody new with this role.
    fn with_role(&mut self, by: &Who, n: usize, role: Role) -> Who {
        let who = self.joined(by, n);
        self.write(by, role_of(&who, role), &[self.last()]);
        who
    }

    fn full(&self, len: usize) -> bool {
        self.entries.len() >= len
    }
}

fn add(who: &Who) -> Body {
    Body::MemberAdd(MemberAdd { identity: who.id })
}

fn role_of(who: &Who, role: Role) -> Body {
    Body::RoleSet(RoleSet {
        target: who.id,
        role,
    })
}

fn ban(who: &Who) -> Body {
    Body::Ban(Ban {
        target: who.id,
        reason: None,
    })
}

fn name(n: usize) -> Body {
    Body::ProfileSet(ProfileSet {
        name: format!("n{n}"),
        avatar: None,
    })
}

fn channel(n: usize) -> Body {
    Body::ChannelCreate(ChannelCreate {
        name: format!("c{n}"),
        topic: String::new(),
    })
}

fn device_add(device: &SigningKey) -> Body {
    Body::DeviceAdd(DeviceChange {
        device: device.public(),
    })
}

fn device_remove(device: &SigningKey) -> Body {
    Body::DeviceRemove(DeviceChange {
        device: device.public(),
    })
}

fn pause(agent: &Who, on: bool) -> Body {
    Body::AgentPause(AgentFlag {
        agent: agent.id,
        on,
    })
}

/// One person's names, in so many lines side by side.
fn names<const LINES: usize>(log: &mut Log, owner: &Who, len: usize) {
    let who = log.joined(owner, 0);
    let mut tips = vec![log.last(); LINES];
    while !log.full(len) {
        let n = log.entries.len();
        tips[n % LINES] = log.write(&who, name(n), &[tips[n % LINES]]);
    }
}

/// None of them has seen another.
fn names_apart(log: &mut Log, owner: &Who, len: usize) {
    let who = log.joined(owner, 0);
    let on = log.last();
    while !log.full(len) {
        log.write(&who, name(log.entries.len()), &[on]);
    }
}

/// Each on two earlier ones, whichever.
fn names_tangled(log: &mut Log, owner: &Who, len: usize) {
    let who = log.joined(owner, 0);
    let (first, mut d) = (log.entries.len() - 1, Dice(77));
    while !log.full(len) {
        let n = log.entries.len();
        let mut pick = || log.entries[first + d.roll(n - first)].id();
        let on = [pick(), pick()];
        log.write(&who, name(n), &on);
    }
}

/// The same, but mostly on something recent.
fn names_tangled_lately(log: &mut Log, owner: &Who, len: usize) {
    let who = log.joined(owner, 0);
    let (first, mut d) = (log.entries.len() - 1, Dice(78));
    while !log.full(len) {
        let n = log.entries.len();
        let mut pick = || log.entries[n - 1 - d.roll((n - first).min(300))].id();
        let on = [pick(), pick(), pick()];
        log.write(&who, name(n), &on);
    }
}

/// Each cites a hundred of the hundred and fifty before the last hundred.
fn names_citing_much(log: &mut Log, owner: &Who, len: usize) {
    let who = log.joined(owner, 0);
    let (first, mut d) = (log.entries.len() - 1, Dice(79));
    while !log.full(len) {
        let n = log.entries.len();
        let up = n.saturating_sub(100).max(first + 1);
        let on: Vec<EntryId> = (0..100)
            .map(|_| log.entries[up - 1 - d.roll((up - first).min(150))].id())
            .collect();
        log.write(&who, name(n), &on);
    }
}

/// A large community, with nobody meaning harm.
fn people(log: &mut Log, owner: &Who, len: usize) {
    let server = log.with_role(owner, 0, Role::Admin);
    let mut n = 1;
    while !log.full(len) {
        let who = log.joined(&server, n);
        if n % 3 == 0 {
            log.write(&who, name(n), &[log.last()]);
        }
        n += 1;
    }
}

/// Somebody pauses their agent and lets it go on, over and over, and then
/// the agent writes.
fn stops(log: &mut Log, owner: &Who, len: usize) {
    let (who, agent) = with_agent(log, owner);
    while !log.full(len / 2) {
        let on = log.entries.len().is_multiple_of(2);
        log.write(&who, pause(&agent, on), &[log.last()]);
    }
    log.write(&who, pause(&agent, false), &[log.last()]);
    while !log.full(len) {
        let dm = Body::DmOpen(DmOpen {
            members: vec![agent.id, who.id],
        });
        log.write(&agent, dm, &[log.last()]);
    }
}

fn with_agent(log: &mut Log, owner: &Who) -> (Who, Who) {
    let who = log.joined(owner, 0);
    let agent = log.identity(key(4, 0), Some(who.id), &[log.last()]);
    log.write(owner, add(&agent), &[agent.id]);
    (who, agent)
}

/// The same, but each of those has seen only the first, and each of what
/// the agent writes has seen others of them.
fn stops_apart(log: &mut Log, owner: &Who, len: usize) {
    let (who, agent) = with_agent(log, owner);
    let (on, mut stops, mut d) = (log.last(), Vec::new(), Dice(80));
    while !log.full(len / 2) {
        stops.push(log.write(&who, pause(&agent, false), &[on]));
    }
    // Ties: each has seen a hundred of them.
    let ties: Vec<EntryId> = stops
        .chunks(100)
        .map(|some| log.write(&who, name(some.len()), some))
        .collect();
    while !log.full(len) {
        let dm = Body::DmOpen(DmOpen {
            members: vec![agent.id, who.id],
        });
        let on: Vec<EntryId> = (0..ties.len() / 2)
            .map(|_| ties[d.roll(ties.len())])
            .take(100)
            .collect();
        log.write(&agent, dm, &on);
    }
}

/// Stops that haven't seen each other, on and off again, and the agent
/// writes in a line that ties in one more with each entry.
fn stops_one_by_one(log: &mut Log, owner: &Who, len: usize) {
    let (who, agent) = with_agent(log, owner);
    let (on, mut stops) = (log.last(), Vec::new());
    while !log.full(2 * len / 3) {
        let stop = log.write(&who, pause(&agent, true), &[on]);
        stops.push(log.write(&who, pause(&agent, false), &[stop]));
    }
    let (mut last, mut n) = (on, 0);
    while !log.full(len) {
        let dm = Body::DmOpen(DmOpen {
            members: vec![agent.id, who.id],
        });
        last = log.write(&agent, dm, &[last, stops[n % stops.len()]]);
        n += 1;
    }
}

/// An admin changes the role of another over and over, who works on
/// meanwhile without having seen it.
fn roles_against_work(log: &mut Log, owner: &Who, len: usize) {
    let bob = log.with_role(owner, 0, Role::Admin);
    let ann = log.with_role(owner, 1, Role::Admin);
    let (mut a, mut b) = (log.last(), log.last());
    while !log.full(len) {
        let role = [Role::Mod, Role::Admin][log.entries.len() / 2 % 2];
        a = log.write(&bob, role_of(&ann, role), &[a]);
        b = log.write(&ann, channel(log.entries.len()), &[b]);
    }
}

/// The same, but whoever does it was banned meanwhile, so nothing of it
/// counts.
fn void_roles_against_work(log: &mut Log, owner: &Who, len: usize) {
    let bob = log.with_role(owner, 0, Role::Admin);
    let ann = log.with_role(owner, 1, Role::Admin);
    let (mut a, mut b) = (log.last(), log.last());
    log.write(owner, ban(&bob), &[a]);
    while !log.full(len) {
        let role = [Role::Mod, Role::Admin][log.entries.len() / 2 % 2];
        a = log.write(&bob, role_of(&ann, role), &[a]);
        b = log.write(&ann, channel(log.entries.len()), &[b]);
    }
}

/// Everybody is an admin, and each bans the next, all at once.
fn chain_of_bans(log: &mut Log, owner: &Who, len: usize) {
    let mut all = Vec::new();
    while !log.full(3 * len / 4) {
        all.push(log.with_role(owner, all.len(), Role::Admin));
    }
    let on = log.last();
    for pair in all.windows(2) {
        log.write(&pair[0], ban(&pair[1]), &[on]);
    }
}

/// Pairs of admins who ban each other, and each pair another one, all at
/// once.
fn quarrels(log: &mut Log, owner: &Who, len: usize) {
    let mut all = Vec::new();
    while !log.full(2 * len / 3) {
        all.push(log.with_role(owner, all.len(), Role::Admin));
    }
    let on = log.last();
    for (i, pair) in all.as_chunks::<2>().0.iter().enumerate() {
        log.write(&pair[0], ban(&pair[1]), &[on]);
        log.write(&pair[1], ban(&pair[0]), &[on]);
        if let Some(next) = all.get(2 * i + 2) {
            log.write(&pair[1], ban(next), &[on]);
        }
    }
}

/// Two admins ban each other very often.
fn one_quarrel(log: &mut Log, owner: &Who, len: usize) {
    let bob = log.with_role(owner, 0, Role::Admin);
    let ann = log.with_role(owner, 1, Role::Admin);
    let on = log.last();
    while !log.full(len) {
        log.write(&bob, ban(&ann), &[on]);
        log.write(&ann, ban(&bob), &[on]);
    }
}

/// The same, and the owner declares all of it void, a hundred at a time,
/// over and over.
fn voids(log: &mut Log, owner: &Who, len: usize) {
    let start = log.entries.len();
    one_quarrel(log, owner, len / 2);
    let bans: Vec<EntryId> = log.entries[start..]
        .iter()
        .filter(|e| e.entry().kind == Kind::BAN)
        .map(|e| e.id())
        .collect();
    let all = log.last();
    let mut on = log.write(owner, name(0), &[all]);
    // (One can't cite thousands of ends: they are tied together first.)
    for some in bans.chunks(200) {
        let mut ends = some.to_vec();
        ends.push(on);
        on = log.write(owner, name(0), &ends);
    }
    let mut n = 0;
    while !log.full(len) {
        let some = bans.iter().cycle().skip(n * 100 % bans.len()).take(100);
        let mut entries: Vec<EntryId> = some.copied().collect();
        entries.sort();
        entries.dedup();
        on = log.write(owner, Body::Void(Void { entries }), &[on]);
        n += 1;
    }
}

/// A moderator bans somebody and lifts it, and they are back. Then the
/// moderator lifts that same ban over and over, each time as if nobody had
/// yet and with something of their own that nobody else has seen, while the
/// one who is back does one thing after the other, in so many lines.
fn lifted_side_by_side<const LINES: usize>(log: &mut Log, owner: &Who, len: usize) {
    let carol = log.with_role(owner, 0, Role::Mod);
    let dave = log.joined(owner, 1);
    let lift = || Body::Unban(Unban { target: dave.id });
    let ban = log.write(&carol, ban(&dave), &[log.last()]);
    let lifted = log.write(&carol, lift(), &[ban]);
    let mut on = [log.write(owner, add(&dave), &[lifted]); LINES];
    let mut n = 0;
    while !log.full(len) {
        let mut seen = ban;
        if LINES > 1 {
            seen = log.write(&carol, name(n), &[ban]);
        }
        let again = log.write(&carol, lift(), &[seen]);
        on[n % LINES] = log.write(&dave, name(n), &[on[n % LINES], again]);
        n += 1;
    }
}

/// The same, and a server lets them in over and over as well, each time as
/// if nobody had yet. Most of those returns are none: they haven't seen the
/// second ban.
fn returns_side_by_side(log: &mut Log, owner: &Who, len: usize) {
    let carol = log.with_role(owner, 0, Role::Mod);
    let dave = log.joined(owner, 1);
    let lift = || Body::Unban(Unban { target: dave.id });
    let first = log.write(&carol, ban(&dave), &[log.last()]);
    let once = log.write(&carol, lift(), &[first]);
    let second = log.write(&carol, ban(&dave), &[once]);
    let twice = log.write(&carol, lift(), &[second]);
    let mut on = log.write(owner, add(&dave), &[twice]);
    let mut n = 0;
    while !log.full(len) {
        let again = log.write(&carol, lift(), &[second]);
        let back = log.write(owner, add(&dave), &[once]);
        on = log.write(&dave, name(n), &[on, again, back]);
        n += 1;
    }
}

/// Somebody adds a device and removes it, over and over.
fn devices_in_a_line(log: &mut Log, owner: &Who, len: usize) {
    let who = log.joined(owner, 0);
    while !log.full(len) {
        let device = key(5, log.entries.len());
        log.write(&who, device_add(&device), &[log.last()]);
        log.write(&who, device_remove(&device), &[log.last()]);
    }
}

/// Every device adds the next, which removes it, and the first one was
/// removed by another that saw none of it.
fn devices_in_the_air(log: &mut Log, owner: &Who, len: usize) {
    let who = log.joined(owner, 0);
    let mut now = who.with(key(5, 0));
    let start = log.write(&who, device_add(&now.key), &[log.last()]);
    log.write(&who, device_remove(&now.key), &[start]);
    let mut seen = start;
    while !log.full(len) {
        let next = who.with(key(5, log.entries.len()));
        seen = log.write(&now, device_add(&next.key), &[seen]);
        seen = log.write(&next, device_remove(&now.key), &[seen]);
        now = next;
    }
}

/// One device adds many, none of which has seen the others, and another
/// removes each.
fn devices_apart(log: &mut Log, owner: &Who, len: usize) {
    let who = log.joined(owner, 0);
    let other = who.with(key(6, 0));
    let start = log.write(&who, device_add(&other.key), &[log.last()]);
    while !log.full(len) {
        let device = key(5, log.entries.len());
        let added = log.write(&who, device_add(&device), &[start]);
        log.write(&other, device_remove(&device), &[added]);
    }
}

/// A long chain of devices that hangs in the air, and removals at its end
/// that take turns in knowing why.
fn devices_on_purpose(log: &mut Log, owner: &Who, len: usize) {
    let who = log.joined(owner, 0);
    let mut now = who.with(key(5, 0));
    let start = log.write(&who, device_add(&now.key), &[log.last()]);
    let gone = log.write(&who, device_remove(&now.key), &[start]);
    let (mut seen, mut chain) = (start, Vec::new());
    while !log.full(len / 2) {
        let next = who.with(key(5, log.entries.len()));
        seen = log.write(&now, device_add(&next.key), &[seen]);
        chain.push(next.key.duplicate());
        now = next;
    }
    while !log.full(len) {
        let n = log.entries.len();
        let on: &[EntryId] = if n.is_multiple_of(2) {
            &[seen]
        } else {
            &[seen, gone]
        };
        log.write(&now, device_remove(&chain[n % 100]), on);
    }
}

/// The same key added very often, by its person, who then uses it.
fn one_device_often(log: &mut Log, owner: &Who, len: usize) {
    let who = log.joined(owner, 0);
    let phone = who.with(key(5, 0));
    let on = log.last();
    while !log.full(len / 2) {
        // (Each differs in its number.)
        log.write(&who, device_add(&phone.key), &[on]);
    }
    while !log.full(len) {
        log.write(&phone, name(log.entries.len()), &[log.last()]);
    }
}

/// One key that is the first device of very many people.
fn one_key_for_many(log: &mut Log, _: &Who, len: usize) {
    let on = log.last();
    while !log.full(len) {
        // (Each cites something else, so that they aren't the same.)
        let nobody = Who {
            key: key(5, 0),
            id: Hash::ZERO,
        };
        let genesis = Body::IdentityGenesis(IdentityGenesis::Person {
            recovery: key(7, log.entries.len()).public(),
        });
        log.write(&nobody, genesis, &[on]);
    }
}

/// Somebody uses one recovery code after the other.
fn recoveries(log: &mut Log, owner: &Who, len: usize) {
    let on = log.last();
    let nobody = Who {
        key: key(5, 0),
        id: Hash::ZERO,
    };
    let genesis = Body::IdentityGenesis(IdentityGenesis::Person {
        recovery: key(7, 0).public(),
    });
    let id = log.write(&nobody, genesis, &[on]);
    let who = Who {
        key: nobody.key,
        id,
    };
    log.write(owner, add(&who), &[id]);
    let mut n = 0;
    while !log.full(len) {
        let code = who.with(key(7, n));
        let body = Body::IdentityRecover(IdentityRecover {
            next: key(7, n + 1).public(),
            devices: Some(vec![who.key.public()]),
        });
        log.write(&code, body, &[log.last()]);
        if n % 2 == 0 {
            log.write(&who, name(n), &[log.last()]);
        }
        n += 1;
    }
}

type Shape = (&'static str, fn(&mut Log, &Who, usize));

const SHAPES: [Shape; 28] = [
    ("lifted side by side", lifted_side_by_side::<1>),
    ("lifted in 30 lines side", lifted_side_by_side::<30>),
    ("returns side by side", returns_side_by_side),
    ("voids", voids),
    ("names in a line", names::<1>),
    ("names in 2 lines", names::<2>),
    ("names in 30 lines", names::<30>),
    ("names apart", names_apart),
    ("names tangled", names_tangled),
    ("names tangled lately", names_tangled_lately),
    ("names citing much", names_citing_much),
    ("people", people),
    ("stops", stops),
    ("stops apart", stops_apart),
    ("one stop after the other", stops_one_by_one),
    ("roles against work", roles_against_work),
    ("void roles against work", void_roles_against_work),
    ("chain of bans", chain_of_bans),
    ("quarrels", quarrels),
    ("one quarrel", one_quarrel),
    ("devices in a line", devices_in_a_line),
    ("devices in the air", devices_in_the_air),
    ("devices apart", devices_apart),
    ("devices on purpose", devices_on_purpose),
    ("one device often", one_device_often),
    ("one key for many", one_key_for_many),
    ("recoveries", recoveries),
    ("only the setup", |log, owner, _| {
        log.joined(owner, 0);
    }),
];

fn memory() -> usize {
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    let line = status.lines().find(|l| l.starts_with("VmRSS:"));
    let kb = line.and_then(|l| l.split_whitespace().nth(1)?.parse().ok());
    kb.unwrap_or(0)
}

fn store_of(log: &Log) -> CommunityStore {
    let mut store = CommunityStore::new(log.entries[0].bytes()).unwrap();
    for e in &log.entries[1..] {
        store.insert_signed(e.clone()).unwrap();
    }
    store
}

/// One more entry, as a server and an app take it: asks whether it counted
/// by what its author knew, stores it, and works out the state.
fn one_more(store: &mut CommunityStore, e: &SignedEntry) -> Duration {
    let start = Instant::now();
    let counted = store.membership().counted_when_signed(e);
    store.insert_signed(e.clone()).unwrap();
    store.membership().state();
    let took = start.elapsed();
    assert!(counted);
    took
}

/// The same, for every run of the tests: far from as long, and with a limit
/// that a slow computer keeps too. (It takes about 10 ms. When every change
/// looked at the whole past of every entry, "people" took 580 ms and
/// "quarrels" 1.6 s, and a hundred times that at ten times the length.)
#[test]
fn one_more_change_stays_cheap() {
    let mut slow = Vec::new();
    for (what, write) in SHAPES {
        if !["names in a line", "people", "quarrels", "recoveries"].contains(&what) {
            continue;
        }
        let (mut log, owner) = Log::new();
        let admin = log.with_role(&owner, 1_000_000, Role::Admin);
        let carl = log.joined(&owner, 1_000_001);
        let early = log.last();
        write(&mut log, &owner, 2000);
        let mut store = store_of(&log);
        store.membership();
        let heads = store.membership().heads();
        // Three times, because something else may be running.
        let on_top = (0..3).map(|n| {
            let e = log.sign(&owner, &channel(n), &heads);
            one_more(&mut store, &e)
        });
        let on_top = on_top.min().unwrap();
        // Somebody bans as if long ago, and an entry hasn't seen it.
        let e = log.sign(&admin, &ban(&carl), &[early]);
        store.insert_signed(e).unwrap();
        store.membership();
        let e = log.sign(&owner, &channel(9), &heads);
        let unseen = one_more(&mut store, &e);
        println!("{what}: {on_top:?}, {unseen:?}");
        if on_top.max(unseen) > Duration::from_millis(400) {
            slow.push((what, on_top, unseen));
        }
    }
    assert!(slow.is_empty(), "{slow:?}");
}

#[test]
#[ignore = "measures; run it in a release build"]
fn what_one_more_change_costs() {
    let lens = std::env::var("POOCH_LONG").unwrap_or("2000,20000".into());
    let shape = std::env::var("POOCH_SHAPE").unwrap_or_default();
    println!(
        "{:<24} {:>6} {:>10} {:>10} {:>10} {:>10} {:>10} {:>8}",
        "shape", "length", "from none", "on top", "backdated", "unseen", "people", "MB"
    );
    for (what, write) in SHAPES.iter().filter(|(n, _)| n.contains(&shape)) {
        for len in lens.split(',').map(|n| n.parse::<usize>().unwrap()) {
            let (mut log, owner) = Log::new();
            let admin = log.with_role(&owner, 1_000_000, Role::Admin);
            let carl = log.joined(&owner, 1_000_001);
            let early = log.last();
            write(&mut log, &owner, len);

            let mut store = store_of(&log);
            let before = memory();
            let start = Instant::now();
            store.membership().state();
            let once = start.elapsed();
            let more = memory().saturating_sub(before);

            let mut on_top = Duration::ZERO;
            for n in 0..3 {
                let heads = store.membership().heads();
                let mut on = heads.clone();
                on.truncate(240);
                if heads.len() > 240 {
                    on.push(early);
                }
                let e = log.sign(&owner, &channel(n), &on);
                on_top += one_more(&mut store, &e) / 3;
            }
            // Somebody bans another as if long ago.
            let e = log.sign(&admin, &ban(&carl), &[early]);
            let backdated = one_more(&mut store, &e);
            let start = Instant::now();
            store.membership().people_events();
            let people = start.elapsed();
            // Somebody has seen all of it but that ban, and a device that
            // was removed as if long ago.
            let mut on = store.membership().heads();
            on.retain(|h| *h != e.id());
            on.truncate(240);
            on.push(early);
            let device = log.sign(&carl, &device_add(&key(9, 9)), &[early]);
            let gone = log.sign(&carl, &device_remove(&key(9, 9)), &[device.id()]);
            store.insert_signed(device).unwrap();
            store.insert_signed(gone).unwrap();
            store.membership();
            // (And bans whoever wrote that one, so it touches it.)
            let e = log.sign(&owner, &ban(&admin), &on);
            let unseen = one_more(&mut store, &e);
            println!(
                "{what:<24} {len:>6} {once:>10.1?} {on_top:>10.1?} {backdated:>10.1?} {unseen:>10.1?} {people:>10.1?} {:>8.1}",
                more as f64 / 1024.0
            );
        }
    }
}
