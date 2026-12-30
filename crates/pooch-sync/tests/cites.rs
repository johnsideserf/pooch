//! Two nodes that hold more loose ends than one of them can list
//! when it asks for something, and an entry that cites those it can't list.
//! It is sent what the entry cites along with it, and if that fills the
//! answer, the entry itself never comes.

#![allow(clippy::unwrap_used)]

use pooch_crypto::SigningKey;
use pooch_sync::{NodeConfig, Output, SyncNode};
use pooch_transport::PeerId;
use pooch_wire::body::{Body, CommunityGenesis, CommunityKind, ProfileSet};
use pooch_wire::{Entry, EntryId, MAX_CITED, SignedEntry};

const SERVER: PeerId = PeerId([1; 32]);
const MEMBER: PeerId = PeerId([2; 32]);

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

fn named(key: &SigningKey, c: EntryId, seq: u64, parents: Vec<EntryId>) -> SignedEntry {
    let body = Body::ProfileSet(ProfileSet {
        name: format!("n{seq}"),
        avatar: None,
    });
    Entry {
        community: c,
        log: c,
        kind: body.kind(),
        author: c,
        seq,
        parents,
        body: body.encode(),
        ..Entry::default()
    }
    .sign(key)
}

fn deliver(from: PeerId, a: &mut SyncNode, b: &mut SyncNode) {
    while let Some(o) = a.poll_output() {
        if let Output::Send { frame, .. } = o {
            b.handle_frame(from, frame.as_bytes());
        }
    }
}

/// Whether an entry on top of the last `cites` of `ends` loose ends gets
/// from the server to a member who has all of them. If those are more than
/// an entry can cite, others tie them together in between.
fn arrives(ends: u64, cites: usize) -> bool {
    let key = SigningKey::from_seed([1; 32]);
    let g = genesis(&key);
    let c = g.id();
    let mut server = SyncNode::new(NodeConfig::server(c, key.duplicate()), g.bytes()).unwrap();
    let cfg = NodeConfig::member(SERVER, key.public());
    let mut member = SyncNode::new(cfg, g.bytes()).unwrap();
    for n in 0..ends {
        let e = named(&key, c, n + 1, vec![c]);
        for node in [&mut server, &mut member] {
            node.add_local(e.bytes()).unwrap();
        }
    }
    let mut heads = server.store().heads(&c);
    let mut cited = heads.split_off(heads.len() - cites);
    let mut seq = 9000;
    while cited.len() > MAX_CITED {
        let mut ties = Vec::new();
        for some in cited.chunks(MAX_CITED) {
            seq += 1;
            let tie = named(&key, c, seq, some.to_vec());
            server.add_local(tie.bytes()).unwrap();
            ties.push(tie.id());
        }
        ties.sort();
        cited = ties;
    }
    let e = named(&key, c, seq + 1, cited);
    server.add_local(e.bytes()).unwrap();
    server.peer_up(MEMBER);
    member.peer_up(SERVER);
    for now in 1..200 {
        server.tick(now);
        member.tick(now);
        for _ in 0..4 {
            deliver(SERVER, &mut server, &mut member);
            deliver(MEMBER, &mut member, &mut server);
        }
    }
    member.store().contains(&e.id())
}

#[test]
fn an_entry_that_cites_the_most_there_can_be_arrives() {
    assert!(arrives(900, MAX_CITED));
}

/// However few one entry cites: what lies behind it can be as wide as you
/// like.
#[test]
fn ties_over_any_number_of_loose_ends_arrive() {
    for ends in [700, 1100, 3000] {
        assert!(arrives(ends, ends as usize), "{ends}");
    }
}

#[test]
fn no_entry_cites_more() {
    let key = SigningKey::from_seed([1; 32]);
    let c = genesis(&key).id();
    let cite = |n: usize| -> Vec<EntryId> {
        let ids = (0..n as u64).map(|i| pooch_crypto::hash_blake3(&i.to_be_bytes()));
        let mut ids: Vec<EntryId> = ids.collect();
        ids.sort();
        ids
    };
    let most = named(&key, c, 1, cite(MAX_CITED));
    assert!(SignedEntry::decode(most.bytes()).is_ok());
    let more = named(&key, c, 1, cite(MAX_CITED + 1));
    assert!(SignedEntry::decode(more.bytes()).is_err());
    // Both lists together.
    let mut both = cite(MAX_CITED);
    let auth_heads = vec![both.pop().unwrap(), pooch_wire::Hash([0xff; 32])];
    let e = Entry {
        auth_heads,
        ..named(&key, c, 1, both).entry().clone()
    };
    assert!(SignedEntry::decode(e.sign(&key).bytes()).is_err());
}
