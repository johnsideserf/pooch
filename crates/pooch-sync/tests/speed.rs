//! What a server with a long history does while nothing happens (spike 17,
//! third review, finding 2). It ticks twenty times a second, so that may
//! not grow with the history. Compares two lengths instead of asking for a
//! time, so it runs in any build.

#![allow(clippy::unwrap_used)]

use std::time::{Duration, Instant};

use pooch_crypto::SigningKey;
use pooch_sync::{NodeConfig, SyncNode};
use pooch_wire::body::{Body, ChannelCreate, CommunityGenesis, CommunityKind, Message, ProfileSet};
use pooch_wire::{Entry, LogId, SignedEntry};

struct Server {
    node: SyncNode,
    key: SigningKey,
    community: LogId,
    seq: u64,
    now: u64,
}

impl Server {
    /// The server signs as the owner, who may say what the community has.
    fn new() -> Server {
        let key = SigningKey::from_seed([1; 32]);
        let body = Body::CommunityGenesis(CommunityGenesis {
            name: "pack".into(),
            community_kind: CommunityKind::Standard,
            expires_at: None,
            recovery: SigningKey::from_seed([2; 32]).public(),
        });
        let g = Entry {
            kind: body.kind(),
            body: body.encode(),
            ..Entry::default()
        }
        .sign(&key);
        let cfg = NodeConfig::server(g.id(), key.duplicate());
        Server {
            node: SyncNode::new(cfg, g.bytes()).unwrap(),
            key,
            community: g.id(),
            seq: 1,
            now: 0,
        }
    }

    fn add(&mut self, log: LogId, body: &Body) -> SignedEntry {
        self.seq += 1;
        let store = self.node.store();
        let auth_heads = if log == self.community {
            Vec::new()
        } else {
            store.heads(&self.community)
        };
        let e = Entry {
            community: self.community,
            log,
            kind: body.kind(),
            author: self.community,
            seq: self.seq,
            parents: store.heads(&log),
            auth_heads,
            body: body.encode(),
            ..Entry::default()
        }
        .sign(&self.key);
        let r = self.node.add_local(e.bytes()).unwrap();
        assert!(r.status.is_accepted(), "{:?}", r.status);
        e
    }

    fn ticks(&mut self, n: u64) {
        for _ in 0..n {
            self.now += 1;
            self.node.tick(self.now);
        }
    }
}

/// How long 200 ticks in which nothing happens take, at best.
fn idle(channels: u32, changes: u32) -> Duration {
    let mut s = Server::new();
    let c = s.community;
    for n in 0..channels {
        let create = Body::ChannelCreate(ChannelCreate {
            name: format!("c{n}"),
            topic: String::new(),
        });
        let log = s.add(c, &create).id();
        let hello = Body::Message(Message {
            text: "hello".into(),
            ..Message::default()
        });
        s.add(log, &hello);
    }
    for n in 0..changes {
        let name = format!("n{n}");
        s.add(c, &Body::ProfileSet(ProfileSet { name, avatar: None }));
        s.ticks(4);
    }
    let kept = s.node.store().statements().count();
    assert!(kept >= changes as usize, "{kept} statements");
    let all = (0..7).map(|_| {
        let start = Instant::now();
        s.ticks(200);
        start.elapsed()
    });
    all.min().unwrap()
}

#[test]
fn an_idle_tick_doesnt_get_slower_with_the_history() {
    let few = 60;
    let (short, long) = (idle(100, few), idle(100, 4 * few));
    println!("200 idle ticks: {short:.1?} after {few} changes, {long:.1?} after four times that");
    assert!(long < short * 2, "{short:?}, then {long:?}");
}
