//! A server that lost its store takes back what the members bring, beyond
//! what each may otherwise add. That has a limit too: somebody who keeps one
//! of the lost entries back could make it last for ever.

#![allow(clippy::unwrap_used)]

use std::time::{Duration, Instant};

use pooch_crypto::SigningKey;
use pooch_log::{CommunityStore, InsertError};
use pooch_sync::{
    GivenBack, LocalError, LogHeads, Message, NodeConfig, NotTaken, Output, Role, SyncNode,
    WRITE_BURST, WRITE_EVERY,
};
use pooch_transport::{PeerId, TransportEvent};
use pooch_wire::body::{
    self, Body, ChannelCreate, CommunityGenesis, CommunityKind, IdentityGenesis, IdentityRecover,
    MemberAdd, ProfileSet,
};
use pooch_wire::{Entry, Hash, IdentityId, LogId, SignedEntry};

/// Points for one of [`Bringer::large`]: 25 KiB and a bit.
const EACH: u64 = 26;
/// What these servers take beside the ordinary allowance.
const GIVEN_BACK: u64 = 100 * EACH;
/// How many of them the ordinary allowance of one device is good for.
const ORDINARY: usize = (WRITE_BURST / 2).div_ceil(EACH) as usize;

fn genesis(key: &SigningKey) -> SignedEntry {
    let body = Body::CommunityGenesis(CommunityGenesis {
        name: "pack".into(),
        community_kind: CommunityKind::Standard,
        expires_at: None,
        recovery: SigningKey::from_seed([9; 32]).public(),
    });
    Entry {
        kind: body.kind(),
        body: body.encode(),
        ..Entry::default()
    }
    .sign(key)
}

/// Whoever hands the entries over, first the owner with a device of theirs.
struct Bringer {
    key: SigningKey,
    who: IdentityId,
    genesis: SignedEntry,
    seq: u64,
}

impl Bringer {
    fn new() -> Bringer {
        let key = SigningKey::from_seed([1; 32]);
        let genesis = genesis(&key);
        Bringer {
            key,
            who: genesis.id(),
            genesis,
            seq: 1,
        }
    }

    /// A server of the community. It signed 100 statements (`lost`: and
    /// holds none of them, nor anything else).
    fn server(&self, lost: bool, given_back: u64) -> SyncNode {
        let c = self.genesis.id();
        // (Its key is its own: what it signed itself is let in anyway.)
        let mut cfg = NodeConfig::server(c, SigningKey::from_seed([2; 32]));
        cfg.first_statement_seq = if lost { 100 } else { 0 };
        cfg.limits.given_back = GivenBack {
            membership: 100,
            content: given_back,
            keys: 100,
        };
        let node = SyncNode::new(cfg, self.genesis.bytes()).unwrap();
        assert_eq!(node.lost_something(), lost);
        node
    }

    fn sign(&mut self, on: &SyncNode, log: LogId, body: &Body) -> SignedEntry {
        let c = self.genesis.id();
        self.seq += 1;
        let auth_heads = if log == c {
            Vec::new()
        } else {
            on.store().heads(&c)
        };
        Entry {
            community: c,
            log,
            kind: body.kind(),
            author: self.who,
            seq: self.seq,
            parents: on.store().heads(&log),
            auth_heads,
            body: body.encode(),
            ..Entry::default()
        }
        .sign(&self.key)
    }

    fn channel(&mut self, on: &mut SyncNode) -> LogId {
        let body = Body::ChannelCreate(ChannelCreate {
            name: "general".into(),
            topic: String::new(),
        });
        let e = self.sign(on, self.genesis.id(), &body);
        on.take_in(e.bytes()).unwrap();
        e.id()
    }

    /// A large message.
    fn message(&mut self, on: &SyncNode, log: LogId) -> SignedEntry {
        let body = Body::Message(body::Message {
            text: "x".repeat(25 * 1024),
            ..body::Message::default()
        });
        self.sign(on, log, &body)
    }

    /// Hands over large messages until the server takes no more, or 2,000.
    fn large(&mut self, on: &mut SyncNode, log: LogId) -> usize {
        self.some(on, log, 2000)
    }

    fn some(&mut self, on: &mut SyncNode, log: LogId, most: usize) -> usize {
        for n in 0..most {
            let e = self.message(on, log);
            match on.take_in(e.bytes()) {
                Ok(_) => {}
                Err(LocalError::NotTaken(NotTaken::TooMuch)) => return n,
                Err(e) => panic!("{e:?}"),
            }
        }
        most
    }

    /// Somebody else, whom the owner lets in.
    fn member(&mut self, on: &mut SyncNode, seed: u8) -> (SigningKey, IdentityId) {
        let c = self.genesis.id();
        let key = SigningKey::from_seed([seed; 32]);
        let recovery = SigningKey::from_seed([seed + 100; 32]).public();
        let body = Body::IdentityGenesis(IdentityGenesis::Person { recovery });
        let mut e = self.sign(on, c, &body).entry().clone();
        e.author = Hash::ZERO;
        let e = e.sign(&key);
        on.take_in(e.bytes()).unwrap();
        let add = Body::MemberAdd(MemberAdd { identity: e.id() });
        let add = self.sign(on, c, &add);
        on.take_in(add.bytes()).unwrap();
        (key, e.id())
    }
}

/// It gets a good deal beyond the ordinary allowance, and then that, and
/// then no more, although it still misses something. What waits comes in
/// with time, as always.
#[test]
fn a_server_that_lost_its_history_doesnt_take_without_end() {
    let mut b = Bringer::new();
    let mut whole = b.server(false, GIVEN_BACK);
    let log = b.channel(&mut whole);
    assert_eq!(b.large(&mut whole, log), ORDINARY);

    let mut lost = b.server(true, GIVEN_BACK);
    lost.time_is(1_000_000);
    let log = b.channel(&mut lost);
    let taken = b.large(&mut lost, log);
    let most = ORDINARY + (GIVEN_BACK / EACH) as usize;
    assert!((most - 1..=most).contains(&taken), "{taken}, not {most}");
    assert!(lost.lost_something());

    lost.time_is(1_000_000 + 2 * 3 * EACH * WRITE_EVERY);
    assert_eq!(b.large(&mut lost, log), 3);
}

/// The same for the history of the membership, which has a share of its own:
/// everybody works all of it out again with each entry, so far less of it
/// fits than of messages.
#[test]
fn nor_of_the_membership() {
    let mut b = Bringer::new();
    let mut lost = b.server(true, GIVEN_BACK);
    let c = b.genesis.id();
    let log = b.channel(&mut lost);
    let mut taken = 1;
    let why = loop {
        let name = format!("n{taken}");
        let e = b.sign(
            &lost,
            c,
            &Body::ProfileSet(ProfileSet { name, avatar: None }),
        );
        match lost.take_in(e.bytes()) {
            Ok(_) => taken += 1,
            Err(e) => break e,
        }
        assert!(taken < 800, "it goes on and on");
    };
    assert!(matches!(why, LocalError::NotTaken(NotTaken::TooMuch)));
    assert_eq!(taken, 100 + pooch_sync::DEVICE_BURST);
    // Messages come in all the same.
    assert!(b.large(&mut lost, log) > 0);
}

/// By default that share is what somebody may add at once anyway: whatever is
/// in that log stays there for good, and every device goes through it with
/// each change to the community (`what_a_change_costs_with_junk_in_the_log`).
#[test]
fn the_share_of_the_membership_stays_quick_to_work_out() {
    let mut b = Bringer::new();
    let c = b.genesis.id();
    let mut cfg = NodeConfig::server(c, SigningKey::from_seed([2; 32]));
    cfg.first_statement_seq = 100;
    let mut lost = SyncNode::new(cfg, b.genesis.bytes()).unwrap();
    let mut taken = 0;
    loop {
        let name = format!("n{taken}");
        let body = Body::ProfileSet(ProfileSet { name, avatar: None });
        let mut e = b.sign(&lost, c, &body).entry().clone();
        // (Side by side, or this test would take long itself.)
        e.parents = vec![c];
        match lost.take_in(e.sign(&b.key).bytes()) {
            Ok(_) => taken += 1,
            Err(LocalError::NotTaken(NotTaken::TooMuch)) => break,
            Err(e) => panic!("{e:?}"),
        }
        assert!(taken < 2 * pooch_sync::PERSON_BURST, "it goes on and on");
    }
    assert_eq!(taken, pooch_sync::PERSON_BURST + pooch_sync::DEVICE_BURST);
}

/// Everybody together gets twice what one can bring, but for the owner:
/// others can neither use up the owner's share nor hold it up.
#[test]
fn nor_from_many_together() {
    let mut b = Bringer::new();
    let mut lost = b.server(true, GIVEN_BACK);
    let log = b.channel(&mut lost);
    let owner = b.key.duplicate();
    let others = [3, 4, 5].map(|n| b.member(&mut lost, n));

    let one = (GIVEN_BACK / EACH) as usize;
    let mut taken = Vec::new();
    for (n, (key, id)) in others.into_iter().enumerate() {
        (b.key, b.who) = (key, id);
        taken.push(b.large(&mut lost, log));
        if n == 0 {
            // In between the owner, who doesn't take it from the others.
            (b.key, b.who) = (owner.duplicate(), b.genesis.id());
            let half = one / 2;
            assert_eq!(b.some(&mut lost, log, half), half);
        }
    }
    let ordinary = ORDINARY..=ORDINARY + 1;
    let both = one + ORDINARY - 1..=one + ORDINARY + 1;
    assert!(
        both.contains(&taken[0]) && both.contains(&taken[1]),
        "{taken:?}"
    );
    assert!(ordinary.contains(&taken[2]), "{taken:?}");

    (b.key, b.who) = (owner, b.genesis.id());
    let rest = b.large(&mut lost, log);
    assert!(rest >= one / 2 + ORDINARY - 1, "{rest} from the owner");
}

/// A connection over which somebody hands over entries.
struct Line {
    peer: PeerId,
    tick: u64,
}

impl Line {
    fn new(on: &mut SyncNode, n: u8, who: IdentityId, key: &SigningKey, tick: u64) -> Line {
        Line::from(on, n, Role::Member, who, key, tick)
    }

    fn from(
        on: &mut SyncNode,
        n: u8,
        role: Role,
        who: IdentityId,
        key: &SigningKey,
        tick: u64,
    ) -> Line {
        let peer = PeerId([n; 32]);
        let community = on.store().community();
        on.handle_event(TransportEvent::PeerUp {
            peer,
            inbound: true,
        });
        on.belongs_to(peer, who, key.public());
        let line = Line { peer, tick };
        line.say(
            on,
            &Message::Hello {
                community,
                role,
                direct: false,
            },
        );
        line
    }

    fn say(&self, on: &mut SyncNode, what: &Message) {
        on.handle_frame(self.peer, &what.encode());
    }

    /// Says that it has these and hands over those that are asked for.
    /// Others that the server asks for get no answer.
    fn hand(&mut self, on: &mut SyncNode, log: LogId, entries: &[SignedEntry]) {
        let heads = entries.iter().map(SignedEntry::id).collect();
        self.say(on, &Message::Heads(vec![LogHeads { log, heads }]));
        for _ in 0..20 {
            self.tick += 1;
            on.tick(self.tick);
            while let Some(out) = on.poll_output() {
                let Output::Send { to, frame } = out else {
                    panic!("cut off: {out:?}");
                };
                let Ok(Message::Want { req, ids, .. }) = Message::decode(frame.as_bytes()) else {
                    continue;
                };
                assert_eq!(to, self.peer);
                for e in entries.iter().filter(|e| ids.contains(&e.id())) {
                    let entries = vec![e.bytes().to_vec()];
                    self.say(on, &Message::Entries { req, entries });
                }
            }
        }
    }
}

/// What waits for something that is missing is paid for once that is there,
/// by whoever brought it, also if they have left since. Or everybody would
/// get a new share with each connection.
#[test]
fn who_left_pays_all_the_same() {
    let mut b = Bringer::new();
    let mut lost = b.server(true, 10 * EACH);
    let log = b.channel(&mut lost);
    let c = b.genesis.id();
    let owner = b.key.duplicate();
    let (mal, id) = b.member(&mut lost, 3);
    // Mal has used up all there is for him.
    (b.key, b.who) = (mal.duplicate(), id);
    let used = b.large(&mut lost, log);
    assert!((ORDINARY + 9..=ORDINARY + 10).contains(&used), "{used}");

    for n in 0..2 {
        (b.key, b.who) = (owner.duplicate(), c);
        let missing = b.message(&lost, log);
        (b.key, b.who) = (mal.duplicate(), id);
        let waiting: Vec<SignedEntry> = (0..15)
            .map(|_| {
                let mut e = b.message(&lost, log).entry().clone();
                e.parents = vec![missing.id()];
                e.sign(&mal)
            })
            .collect();
        let mut line = Line::new(&mut lost, 50 + n, id, &mal, u64::from(n) * 100);
        line.hand(&mut lost, log, &waiting);
        assert_eq!(lost.parked_count(), 15, "all of them wait");
        lost.peer_gone(line.peer);
        lost.take_in(missing.bytes()).unwrap();
        assert_eq!(lost.parked_count(), 0);
        let got = waiting.iter().filter(|e| lost.store().contains(&e.id()));
        assert_eq!(got.count(), 0, "connection {n}");
    }
}

/// An entry can name a message as the log it is in. That will never be one,
/// so nothing waits for it, or it would until the server starts again.
#[test]
fn what_names_a_message_as_its_log_doesnt_wait() {
    let mut b = Bringer::new();
    let mut on = b.server(false, 0);
    let log = b.channel(&mut on);
    let first = b.message(&on, log);
    let of = |b: &mut Bringer, on: &SyncNode| {
        let mut e = b.message(on, first.id()).entry().clone();
        e.parents = Vec::new();
        e.sign(&b.key)
    };
    // It comes before the message, and after it.
    let early = of(&mut b, &on);
    let (key, who) = (b.key.duplicate(), b.who);
    let mut line = Line::new(&mut on, 50, who, &key, 0);
    line.hand(&mut on, first.id(), &[early]);
    assert_eq!(on.parked_count(), 1, "nobody can tell yet");
    on.peer_gone(line.peer);
    on.take_in(first.bytes()).unwrap();
    assert_eq!(on.parked_count(), 0);

    let late = of(&mut b, &on);
    let why = on.take_in(late.bytes());
    let not_a_log = InsertError::NotALog(first.id());
    assert_eq!(why, Err(LocalError::Insert(not_a_log)));
}

/// A later version may have a new kind of entry that makes a log. An app that
/// doesn't know it can't show what is in there, but it mustn't take its
/// server for a liar and cut itself off. Nor does it ask again and again.
#[test]
fn a_log_made_by_an_unknown_kind_doesnt_cost_the_connection() {
    let mut b = Bringer::new();
    let mut from = b.server(false, 0);
    let c = b.genesis.id();
    let mut new = b.message(&from, c).entry().clone();
    new.kind = pooch_wire::Kind(1001);
    new.auth_heads = Vec::new();
    let new = new.sign(&b.key);
    from.take_in(new.bytes()).unwrap();
    // The message comes before what makes its log, and after it.
    for early in [true, false] {
        let server = PeerId([50; 32]);
        let cfg = NodeConfig::member(server, SigningKey::from_seed([2; 32]).public());
        let mut on = SyncNode::new(cfg, b.genesis.bytes()).unwrap();
        let mut inside = b.message(&from, new.id()).entry().clone();
        inside.parents = Vec::new();
        inside.auth_heads = vec![c];
        let inside = inside.sign(&b.key);
        let (key, who) = (b.key.duplicate(), b.who);
        let mut line = Line::from(&mut on, 50, Role::Server, who, &key, 0);
        if early {
            line.hand(&mut on, new.id(), std::slice::from_ref(&inside));
            assert_eq!(on.parked_count(), 1);
        }
        line.hand(&mut on, c, std::slice::from_ref(&new));
        line.hand(&mut on, new.id(), std::slice::from_ref(&inside));
        assert!(on.store().contains(&new.id()));
        assert!(!on.store().contains(&inside.id()));
        assert!(on.rejected().is_empty(), "{:?}", on.rejected());
        assert_eq!((on.parked_count(), on.missing_count()), (0, 0));
    }
}

/// What can't be stored yet because its log isn't here costs nothing
/// either: the first message of a thread cites nothing that is missing.
#[test]
fn what_has_no_log_yet_isnt_paid_twice() {
    let mut b = Bringer::new();
    let mut lost = b.server(true, GIVEN_BACK);
    let log = b.channel(&mut lost);
    let waits = b.message(&lost, Hash([7; 32]));
    for _ in 0..200 {
        assert!(matches!(
            lost.take_in(waits.bytes()),
            Err(LocalError::Insert(_))
        ));
    }
    let taken = b.large(&mut lost, log);
    let most = ORDINARY + (GIVEN_BACK / EACH) as usize;
    assert!((most - 1..=most).contains(&taken), "{taken}, not {most}");
}

/// What can't be stored yet because it builds on something that isn't here
/// is asked for again later, and costs nothing until then.
#[test]
fn what_has_to_wait_isnt_paid_twice() {
    let mut b = Bringer::new();
    let mut lost = b.server(true, GIVEN_BACK);
    let log = b.channel(&mut lost);
    let mut ahead = b.server(true, GIVEN_BACK);
    let body = Body::ProfileSet(ProfileSet {
        name: "n".into(),
        avatar: None,
    });
    let later = b.sign(&ahead, b.genesis.id(), &body);
    ahead.take_in(later.bytes()).unwrap();
    let mut waits = b.message(&lost, log).entry().clone();
    waits.auth_heads = vec![later.id()];
    let waits = waits.sign(&b.key);
    for _ in 0..200 {
        assert!(matches!(
            lost.take_in(waits.bytes()),
            Err(LocalError::Insert(_))
        ));
    }
    let taken = b.large(&mut lost, log);
    let most = ORDINARY + (GIVEN_BACK / EACH) as usize;
    assert!((most - 1..=most).contains(&taken), "{taken}, not {most}");
}

/// What one more change to the community costs when somebody has filled its
/// log with names, written in a line or in several side by side: at the
/// server's door, and in the app that signs it.
#[test]
#[ignore = "measures; run it in a release build"]
fn what_a_change_costs_with_junk_in_the_log() {
    for (lines, junk) in [1, 2, 30]
        .into_iter()
        .flat_map(|l| [0, 1000, 2000, 3000, 20_000].map(|n| (l, n)))
    {
        let mut b = Bringer::new();
        let c = b.genesis.id();
        let empty = b.server(false, 0);
        let mut store = CommunityStore::new(b.genesis.bytes()).unwrap();
        let mut tips = vec![c; lines];
        for n in 0..junk {
            let name = format!("n{n}");
            let e = b.sign(
                &empty,
                c,
                &Body::ProfileSet(ProfileSet { name, avatar: None }),
            );
            let mut f = e.entry().clone();
            f.parents = vec![tips[n % lines]];
            let e = f.sign(&b.key);
            tips[n % lines] = e.id();
            store.insert_signed(e).unwrap();
        }
        let start = Instant::now();
        store.membership();
        let once = start.elapsed();
        let mut cfg = NodeConfig::server(c, SigningKey::from_seed([2; 32]));
        cfg.first_statement_seq = 0;
        let mut server = SyncNode::from_store(cfg, store.clone());
        let host = SigningKey::from_seed([2; 32]).public();
        let cfg = NodeConfig::member(PeerId(host.0), host);
        let mut app = SyncNode::from_store(cfg, store);
        let (mut door, mut signs) = (Duration::ZERO, Duration::ZERO);
        for n in 0..3 {
            let body = Body::ChannelCreate(ChannelCreate {
                name: format!("c{n}"),
                topic: String::new(),
            });
            let e = b.sign(&app, c, &body);
            let start = Instant::now();
            assert!(app.store().membership().counted_when_signed(&e));
            app.add_local(e.bytes()).unwrap();
            app.store().membership().state();
            signs += start.elapsed() / 3;
            let start = Instant::now();
            server.take_in(e.bytes()).unwrap();
            server.store().membership().state();
            door += start.elapsed() / 3;
        }
        println!(
            "{junk:>6} names in {lines} lines: worked out once {once:.1?}, \
             a change at the server {door:.1?}, in the app that signs it {signs:.1?}"
        );
    }
}

/// What an entry cites costs too: working out what was before what takes as
/// long as there are citations.
#[test]
fn whoever_cites_much_pays_for_it() {
    let mut b = Bringer::new();
    let mut on = b.server(false, GIVEN_BACK);
    let log = b.channel(&mut on);
    let mut before = Vec::new();
    let mut points = 0;
    loop {
        let mut e = b.sign(&on, log, &Body::Message(body::Message::default()));
        if before.len() >= 200 {
            let mut f = e.entry().clone();
            f.parents = before[before.len() - 200..].to_vec();
            f.parents.sort();
            e = f.sign(&b.key);
        }
        match on.take_in(e.bytes()) {
            Ok(_) => {}
            Err(LocalError::NotTaken(NotTaken::TooMuch)) => break,
            Err(e) => panic!("{e:?}"),
        }
        points += 1 + e.bytes().len() as u64 / 1024 + e.entry().parents.len() as u64 / 4;
        before.push(e.id());
    }
    let most = WRITE_BURST / 2;
    assert!((most..most + 60).contains(&points), "{points}, not {most}");
}

/// Somebody with a recovery code that names one code after the other.
struct Codes {
    who: IdentityId,
    /// The key of their device.
    device: SigningKey,
    /// What let them in, or what somebody with the device signed last.
    last: Hash,
    used: u64,
    /// Their first code.
    first: SigningKey,
    /// Their first entry, if no server has it yet.
    genesis: Option<SignedEntry>,
}

impl Codes {
    fn new(b: &mut Bringer, on: &mut SyncNode) -> Codes {
        let (device, who) = b.member(on, 50);
        Codes {
            who,
            device,
            last: on.store().heads(&b.genesis.id())[0],
            used: 0,
            first: SigningKey::from_seed([150; 32]), // as `Bringer::member` has it
            genesis: None,
        }
    }

    /// Number `n` of those whom nobody let in.
    fn made_up(b: &mut Bringer, on: &SyncNode, n: u64) -> Codes {
        let of = |what: u8| {
            let mut seed = [what; 32];
            seed[..8].copy_from_slice(&n.to_le_bytes());
            SigningKey::from_seed(seed)
        };
        let (device, first) = (of(80), of(81));
        let recovery = first.public();
        let body = Body::IdentityGenesis(IdentityGenesis::Person { recovery });
        let mut e = b.sign(on, b.genesis.id(), &body).entry().clone();
        e.author = Hash::ZERO;
        let e = e.sign(&device);
        Codes {
            who: e.id(),
            device,
            last: e.id(),
            used: 0,
            first,
            genesis: Some(e),
        }
    }

    /// The code that is good now.
    fn code(&self) -> SigningKey {
        match self.used {
            0 => self.first.duplicate(),
            n => self.next(n),
        }
    }

    /// The code after `n` recoveries. (No two people have the same.)
    fn next(&self, n: u64) -> SigningKey {
        let mut seed = self.who.0;
        seed[..8].copy_from_slice(&n.to_le_bytes());
        SigningKey::from_seed(seed)
    }

    /// The next recovery, signed with `code`.
    fn signed_by(&self, on: &SyncNode, code: &SigningKey) -> SignedEntry {
        let c = on.store().community();
        let body = Body::IdentityRecover(IdentityRecover {
            next: self.next(self.used + 1).public(),
            devices: Some(vec![self.device.public()]),
        });
        Entry {
            community: c,
            log: c,
            kind: body.kind(),
            author: self.who,
            seq: 1,
            parents: on.store().heads(&c),
            body: body.encode(),
            ..Entry::default()
        }
        .sign(code)
    }

    fn recover(&mut self, on: &mut SyncNode) -> Result<(), LocalError> {
        let e = self.signed_by(on, &self.code());
        on.take_in(e.bytes())?;
        self.used += 1;
        Ok(())
    }

    /// All that they have for free come in by syncing, over a connection
    /// with a device that may add nothing any more.
    fn brings_all(&mut self, on: &mut SyncNode, community: LogId) {
        let mut line = Line::new(on, 60, self.who, &self.device, 0);
        for n in 0..pooch_sync::RECOVERIES {
            let e = self.signed_by(on, &self.code());
            line.hand(on, community, std::slice::from_ref(&e));
            assert!(on.store().contains(&e.id()), "number {n}");
            self.used += 1;
        }
    }

    /// Whoever has the device writes names until the server takes no more.
    fn use_up(&mut self, b: &mut Bringer, on: &mut SyncNode) {
        self.use_up_with(b, on, |n| {
            let name = format!("n{n}");
            Body::ProfileSet(ProfileSet { name, avatar: None })
        });
    }

    fn use_up_with(&mut self, b: &mut Bringer, on: &mut SyncNode, body: impl Fn(u64) -> Body) {
        let owner = std::mem::replace(&mut b.key, self.device.duplicate());
        let was = std::mem::replace(&mut b.who, self.who);
        for n in 0.. {
            let mut e = b.sign(on, b.genesis.id(), &body(n)).entry().clone();
            // (As if from before any recovery.)
            e.parents = vec![self.last];
            let e = e.sign(&b.key);
            match on.take_in(e.bytes()) {
                Ok(_) => self.last = e.id(),
                Err(LocalError::NotTaken(NotTaken::TooMuch)) => break,
                Err(e) => panic!("{e:?}"),
            }
        }
        (b.key, b.who) = (owner, was);
    }
}

fn too_much(r: &Result<(), LocalError>) -> bool {
    matches!(r, Err(LocalError::NotTaken(NotTaken::TooMuch)))
}

/// Each recovery names the next code, so one member could go on for ever
/// with a chain of them. All of them stay on every device.
#[test]
fn recoveries_run_out_too() {
    for let_in in [true, false] {
        let mut b = Bringer::new();
        let mut on = b.server(false, GIVEN_BACK);
        let mut them = if let_in {
            Codes::new(&mut b, &mut on)
        } else {
            let mut them = Codes::made_up(&mut b, &on, 7);
            let genesis = them.genesis.take().unwrap();
            on.take_in(genesis.bytes()).unwrap();
            them
        };
        let all = pooch_sync::RECOVERIES + pooch_sync::PERSON_BURST;
        let mut last = Ok(());
        while last.is_ok() && them.used < all + 10 {
            last = them.recover(&mut on);
        }
        assert!(too_much(&last), "{last:?} after {}", them.used);
        // (The first entry of whom nobody let in cost its key, not them.)
        assert_eq!(them.used, all, "let in: {let_in}");
    }
}

/// Whoever stole a device can use up everything that its owner may add. The
/// recovery that gets rid of them goes in all the same, and so do more than
/// anybody needs, and after a while there are new ones.
#[test]
fn a_thief_doesnt_hold_up_a_recovery() {
    let mut b = Bringer::new();
    let mut on = b.server(false, GIVEN_BACK);
    on.time_is(1_000);
    let mut them = Codes::new(&mut b, &mut on);
    them.use_up(&mut b, &mut on);
    for n in 0..pooch_sync::RECOVERIES {
        them.recover(&mut on)
            .unwrap_or_else(|e| panic!("{n}: {e:?}"));
        // The device that is back is the thief's as well.
        them.use_up(&mut b, &mut on);
    }
    on.time_is(1_000 + 3 * pooch_sync::RECOVERY_EVERY);
    for _ in 0..3 {
        them.use_up(&mut b, &mut on);
        them.recover(&mut on).unwrap();
    }
}

/// It also goes in if it comes over the connection of somebody who has used
/// up all of theirs: here the person's own, which the thief shares.
#[test]
fn a_recovery_comes_in_whoever_brings_it() {
    let mut b = Bringer::new();
    let mut on = b.server(false, GIVEN_BACK);
    let mut them = Codes::new(&mut b, &mut on);
    them.use_up(&mut b, &mut on);
    // (A moment later there is room for one more.)
    on.time_is(1);
    them.use_up(&mut b, &mut on);
    let mut line = Line::new(&mut on, 50, them.who, &them.device, 1);
    let c = b.genesis.id();
    let e = them.signed_by(&on, &them.code());
    line.hand(&mut on, c, std::slice::from_ref(&e));
    assert!(on.store().contains(&e.id()));
}

/// Anybody can make up people, each with a code, and each costs one point. If
/// those had recoveries for free too, a point would buy ten at once and ten
/// more every day. So whoever brings them pays, as for anything else.
#[test]
fn made_up_people_have_no_recoveries_for_free() {
    let mut b = Bringer::new();
    let mut on = b.server(false, GIVEN_BACK);
    let (key, who) = b.member(&mut on, 50);
    let c = b.genesis.id();
    let mut line = Line::new(&mut on, 50, who, &key, 0);
    let mut taken = 0;
    for n in 0..100 {
        let mut made_up = Codes::made_up(&mut b, &on, n);
        let genesis = made_up.genesis.take().unwrap();
        let mut all = vec![genesis];
        line.hand(&mut on, c, &all);
        for _ in 0..pooch_sync::RECOVERIES {
            let e = made_up.signed_by(&on, &made_up.code());
            made_up.used += 1;
            line.hand(&mut on, c, std::slice::from_ref(&e));
            all.push(e);
        }
        taken += all.iter().filter(|e| on.store().contains(&e.id())).count() as u64;
    }
    // (One device is good for half of what a person may add.)
    let most = pooch_sync::DEVICE_BURST;
    assert!((most..=most + 1).contains(&taken), "{taken}, not {most}");
}

/// Whoever was let in and is out now has theirs all the same: they were
/// honest, and are to get rid of a thief before they come back.
#[test]
fn somebody_who_was_banned_still_has_recoveries() {
    let mut b = Bringer::new();
    let mut on = b.server(false, GIVEN_BACK);
    let mut them = Codes::new(&mut b, &mut on);
    them.use_up(&mut b, &mut on);
    let ban = Body::Ban(body::Ban {
        target: them.who,
        reason: None,
    });
    let ban = b.sign(&on, b.genesis.id(), &ban);
    on.take_in(ban.bytes()).unwrap();
    them.brings_all(&mut on, b.genesis.id());
}

/// An admin let them in and was banned as if from before that, so today
/// nobody ever let them in. They are no less real.
#[test]
fn nor_does_a_ban_of_who_let_them_in_take_them_away() {
    let mut b = Bringer::new();
    let mut on = b.server(false, GIVEN_BACK);
    let c = b.genesis.id();
    let (admin, admin_id) = b.member(&mut on, 51);
    let up = Body::RoleSet(body::RoleSet {
        target: admin_id,
        role: body::Role::Admin,
    });
    let up = b.sign(&on, c, &up);
    on.take_in(up.bytes()).unwrap();
    let owner = std::mem::replace(&mut b.key, admin);
    b.who = admin_id;
    let mut them = Codes::new(&mut b, &mut on);
    (b.key, b.who) = (owner, c);
    them.use_up(&mut b, &mut on);
    let ban = Body::Ban(body::Ban {
        target: admin_id,
        reason: None,
    });
    let mut ban = b.sign(&on, c, &ban).entry().clone();
    ban.parents = vec![up.id()];
    on.take_in(ban.sign(&b.key).bytes()).unwrap();
    assert!(!on.store().membership().ever_added().contains(&them.who));
    them.brings_all(&mut on, c);
}

/// A restored server that knows them, but not yet that they were let in. A
/// thief with their device has used up all that they and it may add, and
/// others have used up what the server takes of its history. The recovery
/// still goes in when the person hands it over, before what let them in and
/// after it, and so does one that somebody else brings as history.
#[test]
fn a_restored_server_that_doesnt_know_them_takes_their_recovery() {
    let mut b = Bringer::new();
    let c = b.genesis.id();
    // Their own app hands it over, and what let them in comes later.
    let mut lost = b.server(true, 0);
    let mut them = Codes::made_up(&mut b, &lost, 7);
    let genesis = them.genesis.take().unwrap();
    lost.take_in(genesis.bytes()).unwrap();
    them.use_up_with(&mut b, &mut lost, |n| {
        let mut seed = [79; 32];
        seed[..8].copy_from_slice(&n.to_le_bytes());
        let device = SigningKey::from_seed(seed).public();
        Body::DeviceAdd(body::DeviceChange { device })
    });
    them.recover(&mut lost).unwrap();
    let add = Body::MemberAdd(MemberAdd { identity: them.who });
    let add = b.sign(&lost, c, &add);
    lost.take_in(add.bytes()).unwrap();
    for _ in 0..pooch_sync::RECOVERIES {
        them.recover(&mut lost).unwrap();
    }

    // Somebody else brings all of it, in the order in which it happened.
    let mut whole = b.server(false, 0);
    let mut them = Codes::new(&mut b, &mut whole);
    them.recover(&mut whole).unwrap();
    let mut lost = b.server(true, 0);
    let owner = b.key.duplicate();
    let mut line = Line::new(&mut lost, 50, c, &owner, 0);
    let all = whole.store().membership().entries()[1..].to_vec();
    assert_eq!(all.len(), 3);
    line.hand(&mut lost, c, &all);
    assert!(all.iter().all(|e| lost.store().contains(&e.id())));
}

/// A server that is getting its history back takes recoveries that it can't
/// judge yet. Somebody else can't use up a person's with those.
#[test]
fn nobody_uses_up_somebody_elses_recoveries() {
    let mut b = Bringer::new();
    let mut lost = b.server(true, 0);
    let mut them = Codes::new(&mut b, &mut lost);
    for n in 0..pooch_sync::PERSON_BURST + 100 {
        let mut seed = [78; 32];
        seed[..8].copy_from_slice(&n.to_le_bytes());
        let forged = them.signed_by(&lost, &SigningKey::from_seed(seed));
        let _ = lost.take_in(forged.bytes());
    }
    them.use_up(&mut b, &mut lost);
    for _ in 0..pooch_sync::RECOVERIES {
        them.recover(&mut lost).unwrap();
    }
}
