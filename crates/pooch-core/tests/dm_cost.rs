//! What a direct message takes: how long until it is shown and until it
//! counts as sent, and how many bytes everybody gets for it. The same
//! scenario for every way of sending one, so that they can be compared:
//!
//! Alice has a laptop and a desktop computer, Bob has a laptop and a phone,
//! and there are others who have nothing to do with it.
//!
//! ```text
//! cargo test -p pooch-core --release --locked --test dm_cost -- --ignored --nocapture --test-threads 1
//! ```
//!
//! `POOCH_DM_MEMBERS=3,30` chooses the sizes of the community, and
//! `POOCH_DM_RUNS=5` how often it is repeated.

#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, Instant};

use pooch_core::mail::Shown;
use pooch_core::mail::letter::Content;
use pooch_core::member::{CoreEvent, MemberCore};
use pooch_core::memnet::MemCommunity;
use pooch_core::net::{HostStart, JoinAs, RunningHost, Session, enroll_device, join, start_host};
use pooch_core::profile::{NewKeys, Settings};
use pooch_core::send::Draft;
use pooch_core::setup::{HostSetup, create_community};
use pooch_crypto::SigningKey;
use pooch_transport::{PeerId, Transport};
use pooch_transport_mem::SimRng;
use pooch_wire::body::Body;
use pooch_wire::{IdentityId, LogId};
use tokio::sync::mpsc;

const WAIT: Duration = Duration::from_secs(120);
const DEVICES: [&str; 4] = ["alice", "alice2", "bob", "bob2"];

/// A way of sending a direct message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Way {
    /// A log that everybody has, sealed with the keys of an MLS group.
    Log,
    /// Sealed for each device, through the mailbox.
    Mail,
}

const WAYS: [Way; 2] = [Way::Log, Way::Mail];

/// Where to write to.
#[derive(Clone, Copy, Debug)]
enum Talk {
    Log(LogId),
    Mail(IdentityId),
}

/// What happened on a device.
#[derive(Clone, Debug, PartialEq, Eq)]
enum News {
    Shown(String),
    Sent,
}

fn numbers(name: &str, or: &[usize]) -> Vec<usize> {
    match std::env::var(name) {
        Ok(s) => s.split(',').map(|n| n.trim().parse().unwrap()).collect(),
        Err(_) => or.to_vec(),
    }
}

fn send(core: &mut MemberCore, to: Talk, text: &str) {
    match to {
        Talk::Log(log) => {
            let draft = Draft::Message {
                text: text.into(),
                reply_to: None,
                mentions: Vec::new(),
            };
            core.queue(log, draft).unwrap();
        }
        Talk::Mail(who) => {
            core.private_say(&who, text).unwrap();
        }
    }
}

fn news(core: &mut MemberCore) -> Vec<News> {
    let mut out = Vec::new();
    while let Some(ev) = core.next_event() {
        match ev {
            CoreEvent::Stored(ids) => {
                for id in ids {
                    if let Some(Body::Message(m)) = core.open_entry(&id) {
                        out.push(News::Shown(m.text));
                    }
                }
            }
            CoreEvent::Private { id, .. } => {
                if let Some(Shown::Text(text)) = core.private_shown(&id) {
                    out.push(News::Shown(text));
                }
            }
            CoreEvent::Delivered { .. } | CoreEvent::PrivateSent(_) => out.push(News::Sent),
            _ => {}
        }
    }
    out
}

/// A text of `len` bytes that no other message has.
fn text(n: usize, len: usize) -> String {
    let mut t = format!("message {n:06} ");
    while t.len() < len {
        t.push('x');
    }
    t
}

fn at(sorted: &[f64], part: f64) -> f64 {
    let last = sorted.len() - 1;
    sorted[(last as f64 * part).round() as usize]
}

// ---------------------------------------------------------------------
// In memory: bytes and steps
// ---------------------------------------------------------------------

/// `members` people and the server. The first is the owner, who isn't in the
/// conversation.
fn in_memory(dir: &Path, members: usize) -> MemCommunity {
    let mut c = MemCommunity::new(dir, "pack", 7).unwrap();
    let link = c.invite(None).unwrap();
    for who in ["alice", "bob"] {
        c.join(who, &link, None).unwrap();
    }
    for n in 3..members {
        c.join(&format!("m{n}"), &link, None).unwrap();
    }
    c.link_device("alice2", "alice").unwrap();
    c.link_device("bob2", "bob").unwrap();
    c.settle(20_000).unwrap();
    for n in c.nodes.values_mut() {
        n.core.enable_events();
    }
    c
}

fn open_in_memory(c: &mut MemCommunity, way: Way) -> Talk {
    let bob = c.identity("bob").unwrap();
    match way {
        Way::Log => {
            let (dm, _) = c.node("alice").unwrap().core.open_dm(&[bob]).unwrap();
            c.settle(20_000).unwrap();
            for who in DEVICES {
                c.wait_can_post(who, &dm, 20_000).unwrap();
            }
            c.settle(20_000).unwrap();
            Talk::Log(dm)
        }
        Way::Mail => Talk::Mail(bob),
    }
}

/// Bytes since `record` was called last: what everybody sent and got.
fn bytes(c: &MemCommunity) -> (BTreeMap<PeerId, u64>, BTreeMap<PeerId, u64>) {
    let (mut out, mut got) = (BTreeMap::new(), BTreeMap::new());
    for r in c.net.record() {
        *out.entry(r.from).or_default() += r.bytes.len() as u64;
        *got.entry(r.to).or_default() += r.bytes.len() as u64;
    }
    (out, got)
}

#[test]
#[ignore = "measures; run it in a release build"]
fn bytes_and_steps_in_memory() {
    pooch_core::mail::switch::turn_on();
    const MESSAGES: usize = 40;
    /// Longer than a round of comparing heads, and not a multiple of it.
    const APART: usize = 37;
    for members in numbers("POOCH_DM_MEMBERS", &[3, 30, 100]) {
        for way in WAYS {
            let dir = tempfile::tempdir().unwrap();
            let mut c = in_memory(dir.path(), members);
            let talk = open_in_memory(&mut c, way);
            for len in [40, 500, 5000] {
                for _ in 0..200 {
                    c.step().unwrap();
                }
                for n in c.nodes.values_mut() {
                    news(&mut n.core);
                }
                // The same time with nobody writing.
                c.net.record();
                for _ in 0..MESSAGES * APART {
                    c.step().unwrap();
                }
                let (idle_out, idle_got) = bytes(&c);
                let (mut shown, mut sent) = (Vec::new(), Vec::new());
                for n in 0..MESSAGES {
                    let t = text(n, len);
                    send(&mut c.node("alice").unwrap().core, talk, &t);
                    for step in 1..=APART {
                        c.step().unwrap();
                        for who in DEVICES {
                            for x in news(&mut c.node(who).unwrap().core) {
                                match x {
                                    News::Shown(got) if who.starts_with("bob") => {
                                        assert_eq!(got, t);
                                        shown.push(step as f64);
                                    }
                                    News::Shown(_) => {}
                                    News::Sent => sent.push(step as f64),
                                }
                            }
                        }
                    }
                }
                assert_eq!((shown.len(), sent.len()), (2 * MESSAGES, MESSAGES));
                let (out, got) = bytes(&c);
                let peer = |who: &str| c.nodes[who].net.local_peer();
                let server = c.nodes["alice"].core.server_peer();
                let more = |now: &BTreeMap<PeerId, u64>, idle: &BTreeMap<PeerId, u64>, p| {
                    let of = |m: &BTreeMap<PeerId, u64>| m.get(p).copied().unwrap_or(0) as f64;
                    (of(now) - of(idle)) / MESSAGES as f64
                };
                shown.sort_by(f64::total_cmp);
                sent.sort_by(f64::total_cmp);
                println!(
                    "{way:?} members {members} text {len}: bytes per message: \
                     alice sends {:.0}, server sends {:.0}, bob gets {:.0}, bob2 gets {:.0}, \
                     alice2 gets {:.0}, the owner gets {:.0} and sends {:.0}; \
                     steps: shown {}/{}, sent {}/{} (median/95%)",
                    more(&out, &idle_out, &peer("alice")),
                    more(&out, &idle_out, &server),
                    more(&got, &idle_got, &peer("bob")),
                    more(&got, &idle_got, &peer("bob2")),
                    more(&got, &idle_got, &peer("alice2")),
                    more(&got, &idle_got, &peer("owner")),
                    more(&out, &idle_out, &peer("owner")),
                    at(&shown, 0.5),
                    at(&shown, 0.95),
                    at(&sent, 0.5),
                    at(&sent, 0.95),
                );
            }
        }
    }
}

/// Messages in a group of ten, two of them with a second device; and the
/// tree that the server makes when somebody is put out.
#[test]
#[ignore = "measures; run it in a release build"]
fn a_group_of_ten_and_a_removal() {
    pooch_core::mail::switch::turn_on();
    let dir = tempfile::tempdir().unwrap();
    let mut c = in_memory(dir.path(), 10);
    let people = ["alice", "bob", "m3", "m4", "m5", "m6", "m7", "m8", "m9"];
    let others: Vec<IdentityId> = people.iter().map(|p| c.identity(p).unwrap()).collect();
    let core = &mut c.node("owner").unwrap().core;
    let talk = core.private_start(&others).unwrap();
    for len in [4, 5000] {
        for idle in [true, false] {
            c.net.record();
            for n in 0..20 {
                if !idle {
                    let (text, reply_to) = (text(n, len), None);
                    let what = Content::Message { text, reply_to };
                    let core = &mut c.node("owner").unwrap().core;
                    core.private_write(&talk, what).unwrap();
                }
                for _ in 0..37 {
                    c.step().unwrap();
                }
            }
            let (out, got) = bytes(&c);
            let of = |m: &BTreeMap<PeerId, u64>, who: &str| {
                m.get(&c.nodes[who].net.local_peer()).unwrap_or(&0) / 20
            };
            println!(
                "10 people, 12 devices, text {len}, idle {idle}: the writer sends {}, bob gets {}",
                of(&out, "owner"),
                of(&got, "bob")
            );
        }
    }
    for many in [1000u32, 20_000, 100_000] {
        let all: Vec<_> = (0..many)
            .map(|n| pooch_crypto::hash_blake3(&n.to_be_bytes()))
            .collect();
        let start = Instant::now();
        let made = pooch_wire::posted::tree(&[7; 32], &all).1.len();
        println!("tree over {made} envelopes: {:?}", start.elapsed());
    }
}

fn size(dir: &Path) -> u64 {
    let all = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap());
    all.map(|e| match e.metadata().unwrap() {
        m if m.is_dir() => size(&e.path()),
        m => m.len(),
    })
    .sum()
}

/// Memory in use (Linux; 0 elsewhere).
fn memory_kb() -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    let line = status.lines().find_map(|l| l.strip_prefix("VmRSS:"));
    line.and_then(|l| l.split_whitespace().next()?.parse().ok())
        .unwrap_or(0)
}

/// What a message leaves on everybody's disk, and in the memory of all of
/// them together. `POOCH_DM_WAY=log` measures the direct messages in the
/// logs; one way for each run, or the second would use the memory that the
/// first has left.
#[test]
#[ignore = "measures; run it in a release build"]
fn disk_and_memory() {
    pooch_core::mail::switch::turn_on();
    const MESSAGES: u64 = 2000;
    let way = match std::env::var("POOCH_DM_WAY").as_deref() {
        Ok("log") => Way::Log,
        _ => Way::Mail,
    };
    let dir = tempfile::tempdir().unwrap();
    let mut c = in_memory(dir.path(), 10);
    let talk = open_in_memory(&mut c, way);
    let sizes = |c: &MemCommunity| {
        let of = |who: &str| size(&c.nodes[who].dir);
        [size(&c.host_dir), of("alice"), of("bob"), of("owner")]
    };
    let (before, memory) = (sizes(&c), memory_kb());
    let start = Instant::now();
    for n in 0..MESSAGES as usize {
        let (who, to) = if n % 2 == 0 {
            ("alice", "bob")
        } else {
            ("bob", "alice")
        };
        let to = match talk {
            Talk::Mail(_) => Talk::Mail(c.identity(to).unwrap()),
            log => log,
        };
        send(&mut c.node(who).unwrap().core, to, &text(n, 100));
        for _ in 0..12 {
            c.step().unwrap();
        }
        for who in DEVICES {
            news(&mut c.node(who).unwrap().core);
        }
    }
    let took = start.elapsed();
    for _ in 0..400 {
        c.step().unwrap();
    }
    let more: Vec<u64> = sizes(&c)
        .iter()
        .zip(before)
        .map(|(now, was)| now.saturating_sub(was) / MESSAGES)
        .collect();
    println!(
        "{way:?}: bytes on disk per message: server {}, alice {}, bob {}, the owner {}; \
         memory of all 12 devices and the server {} bytes; {:.1} ms for everybody's work",
        more[0],
        more[1],
        more[2],
        more[3],
        memory_kb().saturating_sub(memory) * 1024 / MESSAGES,
        took.as_secs_f64() * 1000.0 / MESSAGES as f64,
    );
}

// ---------------------------------------------------------------------
// Over local Iroh: time
// ---------------------------------------------------------------------

enum Cmd {
    Send(Talk, String),
    Offline(bool),
    Stop,
}

struct Seen {
    who: usize,
    when: Instant,
    what: News,
}

/// A device that runs by itself, as an app does.
struct Device {
    cmd: mpsc::UnboundedSender<Cmd>,
    task: tokio::task::JoinHandle<()>,
}

fn run(mut s: Session, who: usize, seen: mpsc::UnboundedSender<Seen>) -> Device {
    let (cmd, mut todo) = mpsc::unbounded_channel();
    s.core.enable_events();
    let task = tokio::spawn(async move {
        loop {
            tokio::select! {
                c = todo.recv() => match c {
                    Some(Cmd::Send(to, text)) => {
                        send(&mut s.core, to, &text);
                        s.flush().unwrap();
                    }
                    Some(Cmd::Offline(is)) => s.set_offline(is),
                    Some(Cmd::Stop) | None => break,
                },
                r = s.turn() => r.unwrap(),
            }
            for what in news(&mut s.core) {
                let when = Instant::now();
                let _ = seen.send(Seen { who, when, what });
            }
        }
        s.close().await;
    });
    Device { cmd, task }
}

async fn host(data: &Path) -> (RunningHost, std::path::PathBuf) {
    let setup = HostSetup {
        name: "pack".into(),
        settings: Settings::default(),
        bind_ip: std::net::Ipv4Addr::LOCALHOST.into(),
        relay_port: 0,
        quic_port: 0,
        port_mapping: false,
        backup_relay: None,
        device_name: "laptop".into(),
        owner_name: None,
    };
    let created = create_community(data, &setup).unwrap();
    let code = created.code_to_save().unwrap().text();
    let answers = [0, 1].map(|n| (n, code.group(n)));
    created.code_saved(&answers).unwrap();
    let start = HostStart {
        port_mapping: Some(false),
        ..HostStart::default()
    };
    let host = start_host(&created.host_dir, start).await.unwrap();
    (host, created.me_dir)
}

async fn person(data: &Path, link: &str) -> Session {
    let device_name = "laptop".into();
    let who = JoinAs::Person { device_name };
    let mut s = join(data, link, who, WAIT).await.unwrap();
    s.wait_synced(WAIT).await.unwrap();
    s
}

/// Another device of the person at `of`.
async fn another(of: &mut Session, dir: &Path) -> Session {
    let keys = NewKeys::generate().unwrap();
    let device = SigningKey::from_seed(keys.device).public();
    let id = of.core.add_device(device).unwrap();
    of.wait_acked(id, WAIT).await.unwrap();
    let (community, me) = (of.core.store().community(), of.core.identity());
    let server = of.core.profile().config.server.clone();
    enroll_device(dir, server, me, community, keys, "second", WAIT)
        .await
        .unwrap()
}

/// Runs all of them at once until `done` holds for the four.
async fn all_until(four: &mut [Session], what: &str, done: impl Fn(&MemberCore) -> bool) {
    let start = Instant::now();
    while !four.iter().all(|s| done(&s.core)) {
        assert!(start.elapsed() < WAIT, "{what}");
        for s in four.iter_mut() {
            let _ = tokio::time::timeout(Duration::from_millis(5), s.turn()).await;
        }
    }
}

async fn open_over_iroh(four: &mut [Session], bob: IdentityId, way: Way) -> Talk {
    match way {
        Way::Log => {
            let (dm, _) = four[0].core.open_dm(&[bob]).unwrap();
            all_until(four, "keys", |c| c.can_post(&dm).is_ok() && c.synced()).await;
            Talk::Log(dm)
        }
        Way::Mail => Talk::Mail(bob),
    }
}

fn line(name: &str, mut ms: Vec<f64>) {
    ms.sort_by(f64::total_cmp);
    println!(
        "  {name}: median {:.1} ms, 95% {:.1}, 99% {:.1}, most {:.1} ({} measured)",
        at(&ms, 0.5),
        at(&ms, 0.95),
        at(&ms, 0.99),
        at(&ms, 1.0),
        ms.len(),
    );
}

#[test]
#[ignore = "measures; run it in a release build"]
fn time_over_iroh() {
    pooch_core::mail::switch::turn_on();
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(8)
        .thread_stack_size(8 << 20)
        .enable_all()
        .build()
        .unwrap();
    for members in numbers("POOCH_DM_MEMBERS", &[3, 10, 30]) {
        rt.block_on(rt.spawn(async move { time_with(members).await }))
            .unwrap();
    }
}

async fn time_with(members: usize) {
    const MESSAGES: usize = 60;
    let runs = numbers("POOCH_DM_RUNS", &[5])[0];
    let dir = tempfile::tempdir().unwrap();
    let data = |who: &str| dir.path().join(who);
    let (host, me) = host(&data("host")).await;
    let mut alice = person(&data("alice"), &host.link).await;
    let mut bob = person(&data("bob"), &host.link).await;
    let id = bob.core.identity();
    let alice2 = another(&mut alice, &data("alice2")).await;
    let bob2 = another(&mut bob, &data("bob2")).await;
    let mut four = vec![alice, alice2, bob, bob2];
    let (tx, mut seen) = mpsc::unbounded_channel();
    let owner = Session::open(&me, WAIT).await.unwrap();
    let mut others = vec![run(owner, 99, tx.clone())];
    for n in 3..members {
        let s = person(&data(&format!("m{n}")), &host.link).await;
        others.push(run(s, 99, tx.clone()));
    }
    all_until(&mut four, "everybody", |c| c.synced()).await;
    let mut talks = Vec::new();
    for way in WAYS {
        talks.push((way, open_over_iroh(&mut four, id, way).await));
    }
    let mut each = four.into_iter().enumerate();
    let devices: Vec<Device> = each.by_ref().map(|(n, s)| run(s, n, tx.clone())).collect();
    tokio::time::sleep(Duration::from_secs(3)).await;
    let mut rng = SimRng::new(members as u64);
    let mut n = 0;
    for run in 0..runs {
        // Taking turns, so that whatever else the computer does hits both.
        let mut took: BTreeMap<String, Vec<f64>> = BTreeMap::new();
        for _ in 0..MESSAGES {
            for (way, talk) in &talks {
                n += 1;
                let t = text(n, 40);
                while seen.try_recv().is_ok() {}
                let start = Instant::now();
                devices[0].cmd.send(Cmd::Send(*talk, t.clone())).unwrap();
                let (mut shown, mut sent) = (0, false);
                while shown < 3 || !sent {
                    let next = tokio::time::timeout(WAIT, seen.recv()).await;
                    let s = next.unwrap().unwrap();
                    let ms = (s.when - start).as_secs_f64() * 1000.0;
                    let what = match (s.what, s.who) {
                        (News::Shown(got), 1..=3) if got == t => {
                            shown += 1;
                            if s.who == 1 { "own copy" } else { "shown" }
                        }
                        (News::Sent, 0) => {
                            sent = true;
                            "sent"
                        }
                        _ => continue,
                    };
                    let name = format!("{way:?} {what}");
                    took.entry(name).or_default().push(ms);
                }
                let pause = rng.range(30, 230);
                tokio::time::sleep(Duration::from_millis(pause)).await;
            }
        }
        println!("over Iroh, members {members}, run {run}:");
        for (name, ms) in took {
            line(&name, ms);
        }
    }
    // "Sent", with Bob away.
    for d in &devices[2..] {
        d.cmd.send(Cmd::Offline(true)).unwrap();
    }
    tokio::time::sleep(Duration::from_secs(2)).await;
    let mut took: BTreeMap<String, Vec<f64>> = BTreeMap::new();
    for _ in 0..MESSAGES {
        for (way, talk) in &talks {
            n += 1;
            while seen.try_recv().is_ok() {}
            let start = Instant::now();
            devices[0].cmd.send(Cmd::Send(*talk, text(n, 40))).unwrap();
            loop {
                let next = tokio::time::timeout(WAIT, seen.recv()).await;
                let s = next.unwrap().unwrap();
                if s.what == News::Sent && s.who == 0 {
                    let ms = (s.when - start).as_secs_f64() * 1000.0;
                    took.entry(format!("{way:?} sent")).or_default().push(ms);
                    break;
                }
            }
            let pause = rng.range(30, 230);
            tokio::time::sleep(Duration::from_millis(pause)).await;
        }
    }
    println!("over Iroh, members {members}, Bob away:");
    for (name, ms) in took {
        line(&name, ms);
    }
    for d in devices.into_iter().chain(others) {
        let _ = d.cmd.send(Cmd::Stop);
        d.task.await.unwrap();
    }
    host.stop().await.unwrap();
}
