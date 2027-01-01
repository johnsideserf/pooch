//! Statements in a community whose list of logs doesn't fit one frame, and
//! the server's door for messages. Two nodes, every frame by hand.

#![allow(clippy::unwrap_used)]

use pooch_crypto::SigningKey;
use pooch_sync::{LOOSE_ENDS, Message as Msg, NodeConfig, Output, SyncNode, WRITE_BURST};
use pooch_transport::PeerId;
use pooch_wire::body::{Body, ChannelCreate, CommunityGenesis, CommunityKind, Message};
use pooch_wire::statement::{HeadsStatement, LogHeads, StatementDelta};
use pooch_wire::{Entry, EntryId, Hash, LogId, SignedEntry};

const SERVER: PeerId = PeerId([1; 32]);
const MEMBER: PeerId = PeerId([2; 32]);

struct Two {
    /// The owner's. The server signs as the owner too, with its own device.
    key: SigningKey,
    c: LogId,
    server: SyncNode,
    member: SyncNode,
    seq: u64,
    now: u64,
    /// Bytes from the server in statements since the last look.
    stated: usize,
    /// Which of them to lose.
    lose: fn(&Msg) -> bool,
}

impl Two {
    fn new() -> Two {
        let key = SigningKey::from_seed([1; 32]);
        let body = Body::CommunityGenesis(CommunityGenesis {
            name: "pack".into(),
            community_kind: CommunityKind::Standard,
            expires_at: None,
            recovery: SigningKey::from_seed([9; 32]).public(),
        });
        let g = Entry {
            kind: body.kind(),
            body: body.encode(),
            ..Entry::default()
        }
        .sign(&key);
        let c = g.id();
        let device = SigningKey::from_seed([3; 32]);
        let mut server = NodeConfig::server(c, device.duplicate());
        server.max_frame = 30 * 1024;
        let mut member = NodeConfig::member(SERVER, device.public());
        member.max_frame = 30 * 1024;
        let mut two = Two {
            key,
            c,
            server: SyncNode::new(server, g.bytes()).unwrap(),
            member: SyncNode::new(member, g.bytes()).unwrap(),
            seq: 1,
            now: 0,
            stated: 0,
            lose: |_| false,
        };
        let add = Body::DeviceAdd(pooch_wire::body::DeviceChange {
            device: device.public(),
        });
        let e = two.sign(c, &add, vec![c]);
        two.server.add_local(e.bytes()).unwrap();
        two
    }

    fn sign(&mut self, log: LogId, body: &Body, parents: Vec<EntryId>) -> SignedEntry {
        self.seq += 1;
        let auth_heads = if log == self.c {
            Vec::new()
        } else {
            self.server.store().heads(&self.c)
        };
        Entry {
            community: self.c,
            log,
            kind: body.kind(),
            author: self.c,
            seq: self.seq,
            parents,
            auth_heads,
            body: body.encode(),
            ..Entry::default()
        }
        .sign(&self.key)
    }

    fn channels(&mut self, n: u32) -> Vec<LogId> {
        let one = |n| {
            let body = Body::ChannelCreate(ChannelCreate {
                name: format!("c{n}"),
                topic: String::new(),
            });
            let at = self.server.store().heads(&self.c);
            let e = self.sign(self.c, &body, at);
            self.server.add_local(e.bytes()).unwrap();
            let log = e.id();
            let hello = self.message(log, vec![]);
            self.server.add_local(hello.bytes()).unwrap();
            log
        };
        (0..n).map(one).collect()
    }

    /// Ten channels, whose ends together don't fit one frame. (That many
    /// channels would do the same, and take a minute to make.)
    fn wide(&mut self) -> Vec<LogId> {
        let logs = self.channels(10);
        let at = self.server.store().heads(&logs[0]);
        for _ in 0..950 {
            let e = self.message(logs[0], at.clone());
            self.server.add_local(e.bytes()).unwrap();
        }
        logs
    }

    fn message(&mut self, log: LogId, parents: Vec<EntryId>) -> SignedEntry {
        let text = format!("m{}", self.seq);
        let body = Body::Message(Message {
            text,
            ..Message::default()
        });
        self.sign(log, &body, parents)
    }

    fn connect(&mut self) {
        self.server.peer_up(MEMBER);
        self.member.peer_up(SERVER);
    }

    fn run(&mut self, ticks: u64) {
        for _ in 0..ticks {
            self.now += 1;
            self.server.tick(self.now);
            self.member.tick(self.now);
            for _ in 0..4 {
                while let Some(o) = self.server.poll_output() {
                    let Output::Send { frame, .. } = o else {
                        continue;
                    };
                    let bytes = frame.as_bytes();
                    let m = Msg::decode(bytes).unwrap();
                    if matches!(m, Msg::Statement(_) | Msg::Part { .. }) {
                        self.stated += bytes.len();
                    }
                    if !(self.lose)(&m) {
                        self.member.handle_frame(SERVER, bytes);
                    }
                }
                while let Some(o) = self.member.poll_output() {
                    if let Output::Send { frame, .. } = o {
                        self.server.handle_frame(MEMBER, frame.as_bytes());
                    }
                }
            }
        }
        assert!(self.server.take_unsent().is_empty());
        assert!(self.server.rejected().is_empty() && self.member.rejected().is_empty());
    }

    /// The member has heard the server's latest, whole.
    fn up_to_date(&self) -> bool {
        let last = self.server.last_statement().unwrap();
        self.member.statements().any(|s| s == last)
    }

    fn take_stated(&mut self) -> usize {
        std::mem::take(&mut self.stated)
    }
}

/// The first statement comes in parts, and every other one says only what
/// is new.
#[test]
fn a_statement_with_any_number_of_logs_arrives() {
    let mut t = Two::new();
    let logs = t.wide();
    t.run(5);
    t.connect();
    t.run(60);
    assert!(t.up_to_date());
    let whole = t.server.last_statement().unwrap().encode().len();
    assert!(whole > 30 * 1024, "{whole}");
    t.take_stated();
    for log in &logs[1..10] {
        let at = t.server.store().heads(log);
        let e = t.message(*log, at);
        t.server.add_local(e.bytes()).unwrap();
        t.run(5);
        assert!(t.up_to_date());
        let bytes = t.take_stated();
        assert!((1..500).contains(&bytes), "{bytes} bytes");
    }
}

/// The server's statement is longer than any that is kept. It still says
/// that nothing is missing here, or nobody could write any more.
#[test]
fn a_statement_that_is_too_long_to_keep_still_confirms() {
    let mut t = Two::new();
    let logs = t.wide();
    let key = t.member.config().server_key.unwrap();
    t.member.limit_statements(pooch_log::StatementLimits {
        longest: 10_000,
        ..Default::default()
    });
    t.run(5);
    t.connect();
    t.run(60);
    let last = t.server.last_statement().unwrap().clone();
    assert!(!t.member.store().has_statement(&last.id()));
    let missed = t.member.store().missed_statement(&(t.c, key));
    assert_eq!(missed, Some(last.seq), "it is known that there is one");
    assert!(t.member.caught_up_with(&SERVER));
    // And so with every other one.
    let at = t.server.store().heads(&logs[1]);
    let e = t.message(logs[1], at);
    t.server.add_local(e.bytes()).unwrap();
    t.run(10);
    assert!(t.up_to_date() && t.member.caught_up_with(&SERVER));
}

/// A server that isn't honest makes its list longer and longer, each time by
/// less than fits one message. No app holds more than so much of it.
#[test]
fn a_list_that_grows_without_end_isnt_held() {
    let mut t = Two::new();
    let key = t.member.config().server_key.unwrap();
    let mut cfg = NodeConfig::member(SERVER, key);
    cfg.max_frame = 30 * 1024;
    cfg.limits.from_server = 100_000;
    t.member = SyncNode::from_store(cfg, t.member.store().clone());
    t.connect();
    t.run(10);
    let signer = SigningKey::from_seed([3; 32]);
    assert_eq!(signer.public(), key);
    let made_up = |n: u32| {
        let mut b = [9; 32];
        b[..4].copy_from_slice(&n.to_be_bytes());
        Hash(b)
    };
    let mut last = t.server.last_statement().unwrap().clone();
    for n in 1..6 {
        let mut logs: Vec<LogHeads> = last.logs.iter().map(|l| (**l).clone()).collect();
        logs.extend((0..500).map(|k| LogHeads {
            log: made_up(1000 * n + k),
            heads: vec![made_up(k)],
        }));
        let (seq, prev) = (last.seq + 1, Some(last.id()));
        let s = HeadsStatement::sign(&signer, t.c, last.signer, seq, prev, logs);
        let d = StatementDelta::new(&s, Some(&last));
        assert!(d.encode().len() < 50_000);
        let whole = Msg::Statement(Box::new(d)).encode();
        for part in whole.chunks(20_000).enumerate() {
            let m = Msg::Part {
                of: pooch_crypto::hash_blake3(&whole),
                at: part.0 as u32,
                count: whole.chunks(20_000).count() as u32,
                bytes: part.1.to_vec(),
            };
            t.member.handle_frame(SERVER, &m.encode());
        }
        last = s;
    }
    let held: Vec<usize> = t.member.statements().map(|s| s.list_bytes()).collect();
    assert!(held.iter().any(|n| *n > 60_000), "{held:?}");
    assert!(held.iter().all(|n| *n <= 100_000), "{held:?}");
}

/// Many are connected and take nothing for a while. What waits for them is
/// there once, not once for each.
#[test]
fn what_waits_for_many_is_there_once() {
    let mut t = Two::new();
    t.wide();
    t.run(5);
    let community = t.c;
    for n in 0..30 {
        let peer = PeerId([100 + n; 32]);
        t.server.peer_up(peer);
        t.server.room(&peer, 0);
        let hello = Msg::Hello {
            community,
            role: pooch_sync::Role::Member,
            direct: false,
        };
        t.server.handle_frame(peer, &hello.encode());
    }
    let one = t.server.last_statement().unwrap().encode().len();
    let (waiting, there) = t.server.waiting_bytes();
    assert!(waiting > 30 * one, "{waiting}");
    assert!(there < 3 * one, "{there} for {one}");
}

/// A statement that was lost, whole or in part, is missed when the next one
/// builds on it.
#[test]
fn a_statement_that_was_lost_is_asked_for() {
    let losing: [fn(&Msg) -> bool; 2] = [
        |m| matches!(m, Msg::Statement(_) | Msg::Part { .. }),
        |m| matches!(m, Msg::Part { at: 1, .. }),
    ];
    for (n, lose) in losing.into_iter().enumerate() {
        let mut t = Two::new();
        let logs = t.wide();
        t.run(5);
        if n == 0 {
            t.connect();
            t.run(60);
            t.lose = lose;
        } else {
            t.lose = lose;
            t.connect();
        }
        for log in &logs[1..4] {
            let at = t.server.store().heads(log);
            let e = t.message(*log, at);
            t.server.add_local(e.bytes()).unwrap();
            t.run(5);
            assert!(!t.up_to_date(), "{n}");
        }
        // Everything is announced every 25 ticks. It mustn't take that long.
        while t.now % 25 != 1 {
            t.run(1);
        }
        assert!(!t.up_to_date(), "{n}");
        t.lose = |_| false;
        let at = t.server.store().heads(&logs[5]);
        let e = t.message(logs[5], at);
        t.server.add_local(e.bytes()).unwrap();
        t.run(10);
        assert!(t.up_to_date(), "{n}");
    }
}

/// A device that has more loose ends in a log than any honest one: what is
/// over waits there, and gets in once the others have tied some.
#[test]
fn loose_ends_wait_until_others_are_tied() {
    let mut t = Two::new();
    let log = t.channels(1)[0];
    t.connect();
    t.run(40);
    let at = t.server.store().heads(&log);
    let many = LOOSE_ENDS + 20;
    let all: Vec<SignedEntry> = (0..many).map(|_| t.message(log, at.clone())).collect();
    for e in &all {
        t.member.take_in(e.bytes()).unwrap();
    }
    t.run(60);
    let taken = |t: &Two| {
        let s = t.server.store();
        all.iter().filter(|e| s.contains(&e.id())).count()
    };
    // The first is every device's.
    assert_eq!(taken(&t), LOOSE_ENDS + 1);
    assert_eq!(t.server.store().heads(&log).len(), LOOSE_ENDS + 1);
    for _ in 0..3 {
        // The server's own device ties them.
        let at = t.server.store().heads(&log);
        let mut e = t.message(log, at).entry().clone();
        e.device = SigningKey::from_seed([3; 32]).public();
        let e = e.sign(&SigningKey::from_seed([3; 32]));
        t.server.add_local(e.bytes()).unwrap();
        t.run(700);
    }
    assert_eq!(taken(&t), many, "nothing is lost");
}

/// The limit counts what a person writes, and a refused entry most of all.
#[test]
fn what_is_over_the_limit_waits_and_the_rest_goes_on() {
    let mut t = Two::new();
    let log = t.channels(1)[0];
    t.connect();
    t.run(40);
    // Somebody who isn't a device of anybody here.
    let stranger = SigningKey::from_seed([77; 32]);
    let at = t.server.store().heads(&log);
    let made_up = t.message(log, at).entry().clone();
    // (As much as one device may cost.)
    let refused = WRITE_BURST / 2 / 50;
    for n in 0..refused {
        let e = Entry {
            seq: n,
            ..made_up.clone()
        };
        let r = t.server.take_in(e.sign(&stranger).bytes());
        assert!(format!("{r:?}").contains("NeverCounted"));
    }
    // Those cost only the device that signed them: the owner writes on.
    let at = t.server.store().heads(&log);
    let e = t.message(log, at);
    t.member.add_local(e.bytes()).unwrap();
    t.run(60);
    assert!(t.server.store().contains(&e.id()));
    // Brought by the member, they use up what the member has.
    for n in 0..refused + 10 {
        let e = Entry {
            seq: 100_000 + n,
            ..made_up.clone()
        };
        t.member.take_in(e.sign(&stranger).bytes()).unwrap();
    }
    t.run(400);
    let len = t.server.store().len();
    let at = vec![e.id()];
    let e = t.message(log, at);
    t.member.add_local(e.bytes()).unwrap();
    t.run(100);
    assert_eq!(t.server.store().len(), len, "it waits");
    t.run(6000);
    assert!(t.server.store().contains(&e.id()), "and is taken later");
}
