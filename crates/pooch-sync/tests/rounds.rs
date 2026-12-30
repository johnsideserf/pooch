//! The regular round: two hashes instead of all lists. Two nodes
//! that differ always come to the same, whatever gets lost and while both
//! go on writing, and two that don't differ say next to nothing.

#![allow(clippy::unwrap_used)]

use pooch_crypto::SigningKey;
use pooch_sync::{
    HeadsStatement, LogHeads, Message as Msg, NodeConfig, Output, StatementDelta, SyncNode,
};
use pooch_transport::PeerId;
use pooch_wire::body::{
    Body, ChannelCreate, CommunityGenesis, CommunityKind, DeviceChange, IdentityGenesis, MemberAdd,
    Message, Role, RoleSet,
};
use pooch_wire::{Entry, EntryId, Hash, LogId};
use proptest::prelude::*;

const SERVER: PeerId = PeerId([1; 32]);
const MEMBER: PeerId = PeerId([2; 32]);

fn message(text: &str) -> Body {
    let text = text.into();
    Body::Message(Message {
        text,
        ..Message::default()
    })
}

/// A server and the owner's app, which write as two devices of the owner.
struct Pair {
    c: LogId,
    logs: Vec<LogId>,
    nodes: [SyncNode; 2],
    keys: [SigningKey; 2],
    seq: u64,
    now: u64,
    /// What went over the line since the last look, by kind of message.
    sent: Vec<(&'static str, usize)>,
    /// How many bytes each has sent.
    bytes: [usize; 2],
    /// How many ticks the app's clock is ahead: their rounds don't fall
    /// together.
    apart: u64,
}

impl Pair {
    fn new(channels: usize) -> Pair {
        let owner = SigningKey::from_seed([1; 32]);
        let device = SigningKey::from_seed([3; 32]);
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
        };
        let g = g.sign(&owner);
        let c = g.id();
        let server = NodeConfig::server(c, device.duplicate());
        let member = NodeConfig::member(SERVER, device.public());
        let nodes = [
            SyncNode::new(server, g.bytes()).unwrap(),
            SyncNode::new(member, g.bytes()).unwrap(),
        ];
        let mut p = Pair {
            c,
            logs: Vec::new(),
            nodes,
            keys: [device, owner],
            seq: 1,
            now: 0,
            sent: Vec::new(),
            bytes: [0; 2],
            apart: 0,
        };
        let device = p.keys[0].public();
        p.write(1, c, &Body::DeviceAdd(DeviceChange { device }));
        for n in 0..channels {
            let body = Body::ChannelCreate(ChannelCreate {
                name: format!("c{n}"),
                topic: String::new(),
            });
            let log = p.write(1, c, &body);
            p.logs.push(log);
        }
        p
    }

    fn write(&mut self, at: usize, log: LogId, body: &Body) -> EntryId {
        self.seq += 1;
        let s = self.nodes[at].store();
        let auth_heads = if log == self.c {
            Vec::new()
        } else {
            s.heads(&self.c)
        };
        let e = Entry {
            community: self.c,
            log,
            author: self.c,
            kind: body.kind(),
            seq: self.seq,
            parents: s.heads(&log),
            auth_heads,
            body: body.encode(),
            ..Entry::default()
        };
        let e = e.sign(&self.keys[at]);
        self.nodes[at].add_local(e.bytes()).unwrap();
        e.id()
    }

    fn say(&mut self, at: usize, log: usize) {
        let log = self.logs[log % self.logs.len()];
        // A node may not have heard of that channel yet.
        if self.nodes[at].store().contains(&log) {
            let text = format!("m{}", self.seq);
            let body = Body::Message(Message {
                text,
                ..Message::default()
            });
            self.write(at, log, &body);
        }
    }

    fn connect(&mut self) {
        self.nodes[0].peer_up(MEMBER);
        self.nodes[1].peer_up(SERVER);
    }

    /// One tick. `lose` says of each frame whether it gets lost.
    fn tick(&mut self, mut lose: impl FnMut() -> bool) {
        self.now += 1;
        for (at, n) in self.nodes.iter_mut().enumerate() {
            n.tick(self.now + at as u64 * self.apart);
        }
        for _ in 0..4 {
            for at in 0..2 {
                while let Some(o) = self.nodes[at].poll_output() {
                    let Output::Send { frame, .. } = o else {
                        continue;
                    };
                    let bytes = frame.as_bytes();
                    let name = Msg::decode(bytes).unwrap().name();
                    self.sent.push((name, bytes.len()));
                    self.bytes[at] += bytes.len();
                    if !lose() {
                        let from = [SERVER, MEMBER][at];
                        self.nodes[1 - at].handle_frame(from, bytes);
                    }
                }
            }
        }
    }

    fn same(&mut self) -> bool {
        let [a, b] = self.nodes.each_mut().map(|n| {
            let statements = n.store().clone().open_statement_ids();
            (n.all_heads(), statements)
        });
        a == b
    }
}

/// Nobody writes: two hashes each way in every round, however many logs.
#[test]
fn whoever_has_the_same_sends_two_hashes() {
    let mut p = Pair::new(300);
    p.connect();
    for _ in 0..400 {
        p.tick(|| false);
    }
    assert!(p.same());
    p.sent.clear();
    for _ in 0..100 {
        p.tick(|| false);
    }
    let bytes: usize = p.sent.iter().map(|(_, n)| n).sum();
    assert!(
        p.sent.iter().all(|(m, _)| *m == "sync Summary"),
        "{:?}",
        p.sent
    );
    assert!(bytes < 1000, "{bytes}");
}

/// A frame of heads that gets lost is made up for in the next round.
#[test]
fn a_lost_announcement_is_made_up_for() {
    let mut p = Pair::new(3);
    p.connect();
    for _ in 0..200 {
        p.tick(|| false);
    }
    p.say(1, 0);
    p.tick(|| true);
    assert!(!p.same());
    for _ in 0..80 {
        p.tick(|| false);
    }
    assert!(p.same());
}

/// Somebody else at the server, who may sign statements for a while.
struct Admin {
    key: SigningKey,
    id: EntryId,
    all: Vec<HeadsStatement>,
}

impl Pair {
    /// A change to the community that the server takes.
    fn change(&mut self, key: &SigningKey, author: EntryId, body: &Body) -> EntryId {
        self.seq += 1;
        let e = Entry {
            community: self.c,
            log: self.c,
            author,
            kind: body.kind(),
            seq: self.seq,
            parents: self.nodes[0].store().heads(&self.c),
            body: body.encode(),
            ..Entry::default()
        };
        let e = e.sign(key);
        self.nodes[0].add_local(e.bytes()).unwrap();
        e.id()
    }

    fn admin(&mut self) -> Admin {
        let key = SigningKey::from_seed([20; 32]);
        let recovery = SigningKey::from_seed([21; 32]).public();
        let who = Body::IdentityGenesis(IdentityGenesis::Person { recovery });
        let id = self.change(&key, Hash::ZERO, &who);
        let owner = self.keys[1].duplicate();
        self.change(&owner, self.c, &Body::MemberAdd(MemberAdd { identity: id }));
        self.role(id, Role::Admin);
        let all = Vec::new();
        Admin { key, id, all }
    }

    fn role(&mut self, target: EntryId, role: Role) {
        let owner = self.keys[1].duplicate();
        self.change(&owner, self.c, &Body::RoleSet(RoleSet { target, role }));
    }

    /// The admin says that these are the heads of the membership log.
    fn states(&mut self, by: &mut Admin, heads: Vec<EntryId>, prev: Option<Hash>) {
        let logs = vec![LogHeads { log: self.c, heads }];
        let seq = by.all.len() as u64 + 1;
        let s = HeadsStatement::sign(&by.key, self.c, by.id, seq, prev, logs);
        // It comes in from an app of the admin's.
        let app = PeerId([7; 32]);
        if by.all.is_empty() {
            self.nodes[0].peer_up(app);
            let hello = Msg::Hello {
                community: self.c,
                role: pooch_sync::Role::Member,
                direct: false,
            };
            self.nodes[0].handle_frame(app, &hello.encode());
        }
        let m = Msg::Statement(Box::new(StatementDelta::new(&s, None)));
        self.nodes[0].handle_frame(app, &m.encode());
        by.all.push(s);
    }

    /// Nothing but two hashes each way for 100 ticks.
    fn is_quiet(&mut self) -> Result<(), String> {
        self.sent.clear();
        for _ in 0..100 {
            self.tick(|| false);
        }
        let more: Vec<_> = self.sent.iter().filter(|m| m.0 != "sync Summary").collect();
        if more.is_empty() {
            Ok(())
        } else {
            Err(format!("{more:?}"))
        }
    }
}

/// An admin signs statements that name a head which doesn't exist, and is
/// an ordinary member after that. Whoever joins later comes to the same
/// list as those who were there.
#[test]
fn an_admins_old_statements_dont_keep_lists_different() {
    let mut p = Pair::new(3);
    let mut bob = p.admin();
    for n in 0..5 {
        let prev = bob.all.last().map(HeadsStatement::id);
        p.states(&mut bob, vec![Hash([200 + n; 32])], prev);
    }
    p.nodes[0].peer_gone(PeerId([7; 32]));
    let kept = bob
        .all
        .iter()
        .filter(|s| p.nodes[0].store().has_statement(&s.id()));
    assert_eq!(kept.count(), 5, "they are taken while he is an admin");
    p.role(bob.id, Role::Member);
    p.connect();
    for _ in 0..400 {
        p.tick(|| false);
    }
    assert_eq!(p.is_quiet(), Ok(()));
}

/// Somebody writes one message right before each round of the server's, in a
/// community with 6,000 loose ends. The members don't answer every time
/// with a list of all of them.
#[test]
fn a_message_before_each_round_brings_no_lists() {
    let mut p = Pair::new(2);
    let real = p.write(1, p.logs[0], &message("first"));
    let auth_heads = p.nodes[1].store().heads(&p.c);
    p.connect();
    for _ in 0..100 {
        p.tick(|| false);
    }
    for n in 0..6000 {
        let body = message(&format!("end {n}"));
        let e = Entry {
            community: p.c,
            log: p.logs[0],
            author: p.c,
            kind: body.kind(),
            seq: 100_000 + n,
            parents: vec![real],
            auth_heads: auth_heads.clone(),
            body: body.encode(),
            ..Entry::default()
        };
        let e = e.sign(&p.keys[1]);
        for node in &mut p.nodes {
            node.add_local(e.bytes()).unwrap();
        }
    }
    // Rounds don't fall together, the network isn't in step either.
    p.apart = 10;
    for _ in 0..200 {
        p.tick(|| false);
    }
    p.bytes = [0; 2];
    for _ in 0..200 {
        if p.now % 25 == 24 {
            p.say(0, 1);
        }
        p.tick(|| false);
    }
    println!("server {}, member {} bytes", p.bytes[0], p.bytes[1]);
    assert!(p.bytes[1] < 50_000, "{}", p.bytes[1]);
    for _ in 0..100 {
        p.tick(|| false);
    }
    assert!(p.same());
}

/// Nothing is said before both sides know each other.
#[test]
fn nobody_gets_a_hash_before_the_hello() {
    let mut p = Pair::new(3);
    p.nodes[0].peer_up(MEMBER);
    for t in 1..200 {
        p.nodes[0].tick(t);
        while let Some(o) = p.nodes[0].poll_output() {
            if let Output::Send { frame, .. } = o {
                let m = Msg::decode(frame.as_bytes()).unwrap();
                assert_eq!(m.name(), "sync Hello");
            }
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 48,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    /// Whatever an admin with a modified app states, and in whatever chain,
    /// while the member is away for part of it: once the admin is an
    /// ordinary member again, everybody comes to the same and falls silent.
    #[test]
    fn whatever_an_admin_stated_the_lists_become_the_same(
        states in proptest::collection::vec((0..4u8, 0..4u8, any::<u8>()), 1..90),
        away in 0..90usize,
    ) {
        let mut p = Pair::new(2);
        p.connect();
        for _ in 0..60 {
            p.tick(|| false);
        }
        let mut bob = p.admin();
        for (n, (heads, link, x)) in states.into_iter().enumerate() {
            if n == away {
                p.nodes[0].peer_gone(MEMBER);
                p.nodes[1].peer_gone(SERVER);
            }
            if x % 8 == 0 {
                p.role(bob.id, Role::Admin);
            }
            let real = p.nodes[0].store().heads(&p.c);
            let heads = match heads {
                0 | 1 => real,
                2 => vec![Hash([x; 32])],
                _ => [real, vec![Hash([x; 32])]].concat(),
            };
            let prev = match link {
                0 | 1 => bob.all.last().map(HeadsStatement::id),
                2 => None,
                _ => Some(Hash([x; 32])),
            };
            p.states(&mut bob, heads, prev);
            p.tick(|| false);
        }
        p.role(bob.id, Role::Member);
        p.nodes[0].peer_gone(PeerId([7; 32]));
        p.connect();
        for _ in 0..500 {
            p.tick(|| false);
        }
        // One case stays open: a statement that whoever joined later doesn't
        // take shows that the admin's chain is forked. They have only the
        // rest of it.
        let forked = p.nodes.each_ref().map(|n| {
            let all = n.store().statement_forks().into_iter();
            all.map(|f| f.chain).collect::<Vec<_>>()
        });
        if forked[0] == forked[1] {
            prop_assert_eq!(p.is_quiet(), Ok(()));
            prop_assert!(p.same());
        }
        prop_assert!(p.nodes.iter().all(|n| n.rejected().is_empty()));
    }

    /// Both write all the time, and up to half of all frames get lost.
    /// Whatever is a few rounds old has arrived all the same, and once they
    /// stop, both have the same.
    #[test]
    fn two_that_differ_always_come_to_the_same(
        seed in any::<u64>(),
        lost in 0..50u64,
        writes in proptest::collection::vec((0..2usize, 0..4usize, 0..6u32), 20..120),
    ) {
        let mut p = Pair::new(4);
        p.connect();
        for _ in 0..100 {
            p.tick(|| false);
        }
        let mut x = seed | 1;
        let mut lose = move || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x % 100 < lost
        };
        for (at, log, pause) in writes {
            p.say(at, log);
            for _ in 0..pause {
                p.tick(&mut lose);
            }
        }
        // They go on writing, over a line that works again.
        let old: Vec<EntryId> = (0..2)
            .flat_map(|n| p.nodes[n].all_heads())
            .flat_map(|l| l.heads.clone())
            .collect();
        for n in 0..600 {
            p.say(n % 2, n);
            p.tick(|| false);
        }
        for id in old {
            prop_assert!(p.nodes.iter().all(|n| n.store().contains(&id)));
        }
        for _ in 0..400 {
            p.tick(|| false);
        }
        prop_assert!(p.same());
        prop_assert!(p.nodes.iter().all(|n| n.rejected().is_empty()));
    }
}
