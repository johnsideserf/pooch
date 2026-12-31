//! How much memory statements made to be large take, at the peak: in the
//! server and in an app, while they come in and after a restart.
//!
//! One process per step, because the peak of a process never goes down:
//! ```text
//! ATTACK='logs=1000 count=2000 down=1' STEP=make DIR=/some/folder cargo test … -- --ignored
//! STEP=feed ROLE=app DIR=… ; STEP=start ROLE=app DIR=…
//! ```
#![cfg(target_os = "linux")]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::Path;
use std::time::Instant;

use pooch_core::memnet::MemCommunity;
use pooch_core::profile::Profile;
use pooch_crypto::{PublicKey, SigningKey};
use pooch_sync::{Message, NodeConfig, Role, SyncNode};
use pooch_transport::{MAX_FRAME, PeerId};
use pooch_wire::body::{Body, IdentityGenesis, MemberAdd, ProfileSet, RoleSet};
use pooch_wire::statement::{HeadsStatement, LogHeads, StatementDelta};
use pooch_wire::{Entry, EntryId, Hash, IdentityId};

const RENAMES: u64 = 2_000;

fn mb(what: &str) -> f64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let line = status.lines().find(|l| l.starts_with(what)).unwrap();
    let kb: f64 = line.split_whitespace().nth(1).unwrap().parse().unwrap();
    kb / 1024.0
}

fn env(name: &str) -> String {
    std::env::var(name).unwrap_or_default()
}

/// `name=number` out of `ATTACK`.
fn of(attack: &str, name: &str, otherwise: u32) -> u32 {
    let mut all = attack.split_whitespace().filter_map(|p| p.split_once('='));
    let found = all.find(|(n, _)| *n == name);
    found.map_or(otherwise, |(_, v)| v.parse().unwrap())
}

fn made_up(kind: u8, a: u32, b: u32) -> Hash {
    let mut h = [kind; 32];
    h[..4].copy_from_slice(&a.wrapping_mul(0x9E37_79B1).to_be_bytes());
    h[4..8].copy_from_slice(&b.to_be_bytes());
    Hash(h)
}

struct Chain {
    community: Hash,
    seq: u64,
    on: Vec<EntryId>,
    entries: Vec<Vec<u8>>,
}

impl Chain {
    fn add(&mut self, key: &SigningKey, author: Hash, body: &Body) -> Hash {
        self.seq += 1;
        let e = Entry {
            community: self.community,
            log: self.community,
            kind: body.kind(),
            author,
            seq: 1_000 + self.seq,
            parents: self.on.clone(),
            ts: 1_766_000_000_000 + self.seq,
            body: body.encode(),
            ..Entry::default()
        }
        .sign(key);
        self.on = vec![e.id()];
        self.entries.push(e.bytes().to_vec());
        e.id()
    }
}

fn send(out: &mut impl Write, s: &HeadsStatement, base: Option<&HeadsStatement>) -> u64 {
    let bytes = Message::Statement(Box::new(StatementDelta::new(s, base))).encode();
    let frames = if bytes.len() <= MAX_FRAME {
        vec![bytes]
    } else {
        let of = pooch_crypto::hash_blake3(&bytes);
        let pieces: Vec<&[u8]> = bytes.chunks(MAX_FRAME - 64).collect();
        let count = pieces.len() as u32;
        let part = |(at, b): (usize, &&[u8])| Message::Part {
            of,
            at: at as u32,
            count,
            bytes: b.to_vec(),
        };
        let all = pieces.iter().enumerate().map(part);
        all.map(|p| p.encode()).collect()
    };
    let mut sent = 0;
    for f in frames {
        out.write_all(&(f.len() as u32).to_le_bytes()).unwrap();
        out.write_all(&f).unwrap();
        sent += f.len() as u64;
    }
    sent
}

fn make(dir: &Path, attack: &str) {
    let get = |name: &str, otherwise| of(attack, name, otherwise);
    let mut c = MemCommunity::new(dir, "pack", 7).unwrap();
    c.settle(1000).unwrap();
    let host_dir = c.host_dir.clone();
    let owner = c.node("owner").unwrap().core.profile();
    let (id, device) = (
        owner.config.identity_id().unwrap(),
        owner.device.duplicate(),
    );
    let dirs = [host_dir, owner.dir().to_path_buf()];
    drop(c);
    let key = Profile::open(&dirs[0]).unwrap().0.device.public();
    std::fs::write(dir.join("key"), key.0).unwrap();
    for (name, path) in ["server", "app"].iter().zip(&dirs) {
        std::fs::write(dir.join(name), path.to_str().unwrap()).unwrap();
    }
    let (mut host, store) = Profile::open(&dirs[0]).unwrap();
    let server = (host.config.identity_id().unwrap(), host.device.duplicate());
    let community = store.community();
    let mut chain = Chain {
        community,
        seq: 0,
        on: store.heads(&community),
        entries: Vec::new(),
    };
    // Who signs: the server, or the owner and other admins.
    let mut signers: Vec<(IdentityId, SigningKey)> = vec![(id, device.duplicate())];
    for n in 1..get("admins", 1) {
        let key = SigningKey::from_seed([50 + n as u8; 32]);
        let recovery = SigningKey::from_seed([49; 32]).public();
        let genesis = Body::IdentityGenesis(IdentityGenesis::Person { recovery });
        let who = chain.add(&key, Hash::ZERO, &genesis);
        chain.add(&device, id, &Body::MemberAdd(MemberAdd { identity: who }));
        let role = pooch_wire::body::Role::Admin;
        chain.add(&device, id, &Body::RoleSet(RoleSet { target: who, role }));
        signers.push((who, key));
    }
    // (The server goes on from its last one.)
    let mut before = None;
    if get("server", 0) == 1 {
        before = store.latest_statement_of(&server.1.public()).cloned();
        signers = vec![server];
    }
    let mut line = chain.on.clone();
    for n in 0..RENAMES {
        let name = format!("Ana {n}");
        let body = Body::ProfileSet(ProfileSet { name, avatar: None });
        line.push(chain.add(&device, id, &body));
    }
    host.persist(&chain.entries).unwrap();
    drop(host);
    let (mut app, _) = Profile::open(&dirs[1]).unwrap();
    app.persist(&chain.entries).unwrap();
    drop(app);

    let file = std::fs::File::create(dir.join("frames")).unwrap();
    let (mut out, mut sent) = (BufWriter::new(file), 0);
    let (logs, heads) = (get("logs", 0), get("heads", 1));
    let (count, down) = (get("count", 0), get("down", 0) == 1);
    let base = before.as_ref().map_or(0, |s| s.seq);
    for (who, key) in &signers {
        let sign =
            |seq: u32, prev: Option<&HeadsStatement>, mem: Vec<Hash>, rows: Vec<LogHeads>| {
                let mut all = rows;
                let old = before.iter().flat_map(|b| &b.logs);
                all.extend(old.filter(|l| l.log != community).map(|l| (**l).clone()));
                all.push(LogHeads {
                    log: community,
                    heads: mem,
                });
                let prev = prev.map(HeadsStatement::id);
                HeadsStatement::sign(key, community, *who, base + u64::from(seq), prev, all)
            };
        let of_line = |n: u32| vec![line[(n as usize).min(line.len() - 1)]];
        if let Some(s) = &before {
            sent += send(&mut out, s, None);
        }
        let first = sign(1, before.as_ref(), of_line(0), Vec::new());
        sent += send(&mut out, &first, None);
        let mut last = first;
        // Lists that grow, of what everybody has, under made-up logs.
        let mut rows: Vec<LogHeads> = Vec::new();
        for n in 0..get("grow", 0) {
            let more = |i| LogHeads {
                log: made_up(3, n * 1_000 + i, 0),
                heads: line[..get("known", 1).min(line.len() as u32) as usize].to_vec(),
            };
            rows.extend((0..get("each", 60)).map(more));
            let s = sign(2 + n, Some(&last), of_line(0), rows.clone());
            sent += send(&mut out, &s, Some(&last));
            last = s;
        }
        // Each at another change of the membership log, with new heads.
        let list = |n: u32| -> Vec<LogHeads> {
            let row = |l| LogHeads {
                log: made_up(1, l, 0),
                heads: (0..heads).map(|h| made_up(2, l * heads + h, n)).collect(),
            };
            (0..logs).map(row).collect()
        };
        // Many that wait for something nobody has, some with new lists.
        let from = 2 + get("grow", 0);
        for n in 0..get("aside", 0) {
            let mem = vec![line[0], made_up(4, n, 0)];
            let new = if logs > 0 { list(n) } else { rows.clone() };
            let s = sign(from + n, Some(&last), mem, new);
            sent += send(&mut out, &s, Some(&last));
            last = s;
        }
        let mut ids: BTreeMap<u32, Hash> = BTreeMap::from([(1, last.id())]);
        let nth = |n: u32, ids: &BTreeMap<u32, Hash>| {
            let mut all = list(n);
            all.push(LogHeads {
                log: community,
                heads: of_line(n),
            });
            let old = before.iter().flat_map(|b| &b.logs);
            all.extend(old.filter(|l| l.log != community).map(|l| (**l).clone()));
            let prev = ids.get(&(n - 1)).copied();
            HeadsStatement::sign(key, community, *who, base + u64::from(n), prev, all)
        };
        for n in 2..2 + count {
            let s = nth(n, &ids);
            ids.insert(n, s.id());
            if !down {
                sent += send(&mut out, &s, None);
            }
        }
        for n in (2..2 + count).rev().filter(|_| down) {
            sent += send(&mut out, &nth(n, &ids), None);
        }
    }
    out.flush().unwrap();
    println!("made: {:.0} MB of frames", sent as f64 / 1e6);
}

fn run(dir: &Path, feed: bool) {
    let server = env("ROLE") == "server";
    let place = |role: &str| std::fs::read_to_string(dir.join(role)).unwrap();
    let mine = place(&env("ROLE"));
    let start = Instant::now();
    let (mut profile, mut store) = Profile::open(Path::new(&mine)).unwrap();
    store.membership();
    let me = profile.config.identity_id().unwrap();
    let key = profile.device.duplicate();
    let peer = PeerId([5; 32]);
    let cfg = if server {
        NodeConfig::server(me, key)
    } else {
        let host = std::fs::read(dir.join("key")).unwrap();
        NodeConfig::member(peer, PublicKey(host.try_into().unwrap()))
    };
    store.enable_statement_journal();
    let mut node = SyncNode::from_store(cfg, store);
    node.enable_journal();
    let (kept, before) = (profile.statements_kept(), mb("VmRSS"));
    if feed {
        node.peer_up(peer);
        let hello = Message::Hello {
            community: node.store().community(),
            role: if server { Role::Member } else { Role::Server },
            direct: false,
        };
        node.handle_frame(peer, &hello.encode());
        // So many others are connected and take nothing.
        let many = std::env::var("PEERS").map_or(0, |n| n.parse().unwrap());
        for n in 0..many {
            let other = PeerId([100 + n; 32]);
            node.peer_up(other);
            node.room(&other, 0);
            let hello = Message::Hello {
                community: node.store().community(),
                role: Role::Member,
                direct: false,
            };
            node.handle_frame(other, &hello.encode());
        }
        let file = std::fs::File::open(dir.join("frames")).unwrap();
        let (mut file, mut len, mut tick) = (BufReader::new(file), [0; 4], 0);
        let (mut frames, mut slowest, mut waited) = (0, 0.0_f64, (0, 0));
        while file.read_exact(&mut len).is_ok() {
            let mut frame = vec![0; u32::from_le_bytes(len) as usize];
            file.read_exact(&mut frame).unwrap();
            let at = Instant::now();
            node.handle_frame(peer, &frame);
            slowest = slowest.max(at.elapsed().as_secs_f64());
            waited = waited.max(node.waiting_bytes());
            frames += 1;
            if frames % 16 == 0 {
                tick += 1;
                node.tick(tick);
                while node.poll_output().is_some() {}
                let changes = node.take_statement_changes();
                if let Err(e) = profile.persist_statements(changes) {
                    println!("hosting ended: {e}");
                    break;
                }
            }
        }
        let changes = node.take_statement_changes();
        let end = profile.persist_statements(changes);
        println!(
            "{frames} frames, the slowest {:.0} ms, end {end:?}, waiting for others {:.0} MB, there {:.0} MB, refused {:?}",
            slowest * 1e3,
            waited.0 as f64 / 1e6,
            waited.1 as f64 / 1e6,
            node.rejected().len()
        );
    }
    let file = Path::new(&mine).join("statements.kv");
    println!(
        "{} {}: peak {:.0} MB, now {:.0} MB, before {before:.0} MB; {} forks, {} statements held, {} on disk ({kept} at the start), file {:.0} MB, {:.1} s",
        env("STEP"),
        env("ROLE"),
        mb("VmHWM"),
        mb("VmRSS"),
        node.store().statement_forks().len(),
        node.store().statements().count(),
        profile.statements_kept(),
        std::fs::metadata(file).unwrap().len() as f64 / 1e6,
        start.elapsed().as_secs_f64(),
    );
}

#[test]
#[ignore = "measures; run it in a release build, see above"]
fn how_much_memory_statements_take() {
    let dir = env("DIR");
    let dir = Path::new(&dir);
    match env("STEP").as_str() {
        "make" => make(dir, &env("ATTACK")),
        "feed" => run(dir, true),
        _ => run(dir, false),
    }
}
