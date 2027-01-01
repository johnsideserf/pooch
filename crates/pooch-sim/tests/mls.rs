//! Spike 4 scenarios with real MLS (openmls, suite 0x0010): groups follow
//! the membership log, Commits are sequenced, bodies are sealed with
//! period keys. See docs/poc/spike-4.md.
//!
//! MLS randomness comes from the OS, so key and ciphertext bytes differ
//! run to run; every decision (who commits, who sequences, which Commit
//! wins) is deterministic, so the outcomes checked here are too.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use pooch_group::chain::KeyLog;
use pooch_group::period::WEEK_MS;
use pooch_group::{FORK_WINDOW_MS, GroupKind, HistoryPolicy};
use pooch_log::EntryStatus;
use pooch_sim::{SeedGuard, Sim, SimBuilder, SimError, seeds};
use pooch_transport_mem::{Faults, SimRng};
use pooch_wire::body::{
    AgentCap, AgentCaps, Ban, Blob, Body, ChannelCreate, ChannelScope, KeyBlob, Message, MlsCommit,
    MlsOrder, Role,
};
use pooch_wire::{EntryId, LogId, SignedEntry};

const SETTLE: u64 = 4000;

fn settle(sim: &mut Sim) {
    if let Err(e) = sim.run_until_quiet(SETTLE) {
        panic!("{e}");
    }
    sim.check_converged().unwrap();
    if let Err(e) = sim.check_groups() {
        panic!("{e}");
    }
}

/// Posts; a queued message is sent by a later step.
fn post(sim: &mut Sim, who: &str, channel: &str, text: &str) {
    match sim.post(who, channel, text) {
        Ok(_) | Err(SimError::Queued(_)) => {}
        Err(e) => panic!("{who} could not post: {e}"),
    }
}

fn reads(sim: &Sim, who: &str, channel: &str, text: &str) -> bool {
    let log = sim.channel(channel).unwrap();
    sim.texts(who, &log).unwrap().iter().any(|t| t == text)
}

/// How many times `who` sees `text` in `channel`.
fn times(sim: &Sim, who: &str, channel: &str, text: &str) -> usize {
    let log = sim.channel(channel).unwrap();
    sim.texts(who, &log)
        .unwrap()
        .iter()
        .filter(|t| *t == text)
        .count()
}

/// An app keeps one copy of a group for all that it applies within an hour,
/// and another for what comes later: each is kept for 72 hours from when it
/// was made. Whoever was put out and let in again gets one of their own: what
/// they had before can't lead to what comes now.
#[test]
fn a_copy_is_made_every_hour_and_after_coming_back() {
    let mut sim = SimBuilder::new(4711)
        .mls()
        .member("alice", Role::Member)
        .member("bob", Role::Member)
        .member("carl", Role::Member)
        .member("dora", Role::Member)
        .pending("carl")
        .pending("dora")
        .build();
    settle(&mut sim);
    let g = general(&sim);
    let slot = |sim: &Sim| sim.engine("bob").unwrap().chain(g).len();
    let copies = |sim: &Sim| sim.engine("bob").unwrap().copies(g);
    sim.pass_time(FORK_WINDOW_MS + 3_600_000);
    settle(&mut sim);
    assert!(copies(&sim).is_empty());
    let first = slot(&sim);
    for name in ["carl", "dora"] {
        sim.add_member("owner", name).unwrap();
        settle(&mut sim);
    }
    assert!(slot(&sim) > first + 1);
    assert_eq!(copies(&sim), [first]);
    sim.pass_time(2 * 3_600_000);
    let second = slot(&sim);
    sim.remove("owner", "dora").unwrap();
    settle(&mut sim);
    assert_eq!(copies(&sim), [first, second]);
    // Out and in again, all within the same hour.
    sim.remove("owner", "bob").unwrap();
    settle(&mut sim);
    sim.add_member("owner", "bob").unwrap();
    settle(&mut sim);
    let back = slot(&sim);
    sim.add_member("owner", "dora").unwrap();
    settle(&mut sim);
    assert_eq!(copies(&sim), [first, second, back]);
}

/// The group of the `general` channel (every channel has its own).
fn general(sim: &Sim) -> GroupKind {
    GroupKind::Channel(sim.channel("general").unwrap())
}

fn open_epoch(sim: &Sim, who: &str) -> Option<u64> {
    sim.engine(who).unwrap().epoch(general(sim))
}

#[test]
fn members_join_chat_and_converge() {
    let mut sim = SimBuilder::new(1)
        .mls()
        .member("alice", Role::Member)
        .member("bob", Role::Member)
        .build();
    settle(&mut sim);
    for who in ["owner", "alice", "bob", "server"] {
        assert!(
            open_epoch(&sim, who).is_some(),
            "{who} joined #general's group"
        );
    }
    post(&mut sim, "alice", "general", "hello from alice");
    post(&mut sim, "bob", "general", "hi alice");
    settle(&mut sim);
    for who in ["owner", "alice", "bob", "server"] {
        assert!(reads(&sim, who, "general", "hello from alice"), "{who}");
        assert!(reads(&sim, who, "general", "hi alice"), "{who}");
    }
    // Every content entry is sealed: the plaintext is nowhere in the
    // stored bytes, and the authority metadata is readable.
    let log = sim.channel("general").unwrap();
    for e in sim.log_entries("server", &log).unwrap() {
        let bytes = e.bytes();
        assert!(e.entry().epoch.is_some());
        assert!(!bytes.windows(5).any(|w| w == b"hello"));
        assert!(!bytes.windows(8).any(|w| w == b"hi alice"));
    }
}

/// Post-quantum keys make a Welcome for a dozen devices larger than one
/// entry may be: it travels as `key_blob` pieces, and everyone joins.
#[test]
fn large_welcome_is_split_into_blobs() {
    let mut b = SimBuilder::new(13).mls();
    let names: Vec<String> = (0..11).map(|i| format!("p{i}")).collect();
    for n in &names {
        b = b.member(n, Role::Member);
    }
    let mut sim = b.build();
    settle(&mut sim);
    let blobs = sim
        .store("server")
        .unwrap()
        .key_entries()
        .iter()
        .filter(|e| e.entry().kind == pooch_wire::Kind::KEY_BLOB)
        .count();
    assert!(blobs > 0, "the Welcome was split");
    for e in sim.store("server").unwrap().key_entries() {
        assert!(e.bytes().len() < 30 * 1024);
    }
    post(&mut sim, "p10", "general", "a crowd");
    settle(&mut sim);
    for n in &names {
        assert!(reads(&sim, n, "general", "a crowd"), "{n}");
    }
}

/// Someone's key package is lost with their store before anybody got it.
/// Without it nobody could add them, ever.
#[test]
fn a_lost_key_package_is_published_again() {
    let mut sim = SimBuilder::new(12)
        .mls()
        .member("alice", Role::Member)
        .member("bob", Role::Member)
        .preload()
        .build();
    sim.partition(&[&["server", "owner", "alice"], &["bob"]])
        .unwrap();
    sim.run(20);
    assert!(!sim.store("bob").unwrap().key_entries().is_empty());
    sim.crash("bob", false).unwrap();
    sim.run(5);
    sim.restart("bob").unwrap();
    sim.heal();
    settle(&mut sim);
    post(&mut sim, "alice", "general", "hello bob");
    settle(&mut sim);
    assert!(reads(&sim, "bob", "general", "hello bob"));
}

#[test]
fn removed_member_cannot_read_after_removal() {
    let mut sim = SimBuilder::new(2)
        .mls()
        .member("alice", Role::Member)
        .member("bob", Role::Member)
        .build();
    settle(&mut sim);
    post(&mut sim, "alice", "general", "before the ban");
    settle(&mut sim);
    assert!(reads(&sim, "bob", "general", "before the ban"));
    let epoch_before = open_epoch(&sim, "owner").unwrap();

    sim.ban("owner", "bob").unwrap();
    settle(&mut sim);
    assert!(open_epoch(&sim, "owner").unwrap() > epoch_before);
    // Bob's state as he holds it now, after the removal (a thief with
    // his disk has the same).
    let saved = sim.saved_engine("bob").unwrap();
    post(&mut sim, "alice", "general", "after the ban");
    post(&mut sim, "owner", "general", "bob is gone");
    settle(&mut sim);
    assert!(reads(&sim, "alice", "general", "after the ban"));

    let thief = sim.load_engine(&saved).expect("saved state loads");
    let server_store = sim.store("server").unwrap();
    let log = sim.channel("general").unwrap();
    let mut after = 0;
    for e in sim.log_entries("server", &log).unwrap() {
        if e.entry().epoch.unwrap_or(0) > epoch_before {
            after += 1;
            assert!(
                thief.open(server_store, &e).is_none(),
                "bob opened a post-removal entry"
            );
        }
    }
    assert!(after >= 2);
    // Seeing his removal, he settles down: he doesn't join and leave the
    // group again (and save that to disk) at every step.
    let mut again = sim.load_engine(&saved).unwrap();
    let key = sim.author("bob").unwrap().key();
    let store = sim.store("server").unwrap();
    again.step(store, key, 1);
    again.take_dirty();
    for now in 2..5 {
        assert!(again.step(store, key, now).is_empty());
        assert!(!again.take_dirty(), "bob's group state keeps changing");
    }
    let server_store = store;
    // He still has what was sent while he was a member.
    let old = sim
        .log_entries("server", &log)
        .unwrap()
        .into_iter()
        .find(|e| e.entry().epoch.unwrap_or(u64::MAX) <= epoch_before)
        .unwrap();
    assert!(thief.open(server_store, &old).is_some());
}

#[test]
fn removal_during_partition_queues_until_commit() {
    // A long sequencer wait, so the ban reaches alice before anyone
    // commits the removal.
    let mut sim = SimBuilder::new(3)
        .mls()
        .mls_delay(30_000)
        .member("alice", Role::Member)
        .member("bob", Role::Member)
        .build();
    settle(&mut sim);
    let epoch = open_epoch(&sim, "owner").unwrap();
    sim.partition(&[&["owner", "alice"], &["server", "bob"]])
        .unwrap();
    sim.run(5);
    sim.ban("owner", "bob").unwrap();
    sim.run(5);
    // Alice, cut off from every sequencer, holds the ban: bob is still a
    // leaf of the current epoch, so her message waits.
    sim.partition(&[&["alice"], &["server", "owner", "bob"]])
        .unwrap();
    assert!(matches!(
        sim.post("alice", "general", "queued while bob is still a leaf"),
        Err(SimError::Queued(pooch_group::Blocked::PendingRemoval))
    ));
    sim.run(150);
    assert_eq!(sim.node("alice").unwrap().outbox_len(), 1);
    // The removal landed on the other side.
    assert!(open_epoch(&sim, "owner").unwrap() > epoch);
    assert_eq!(open_epoch(&sim, "alice"), Some(epoch));

    sim.heal();
    settle(&mut sim);
    assert_eq!(sim.node("alice").unwrap().outbox_len(), 0);
    assert!(reads(
        &sim,
        "owner",
        "general",
        "queued while bob is still a leaf"
    ));
    assert!(!reads(
        &sim,
        "bob",
        "general",
        "queued while bob is still a leaf"
    ));
    // It was sealed for an epoch without bob.
    let log = sim.channel("general").unwrap();
    let e = sim.log_entries("server", &log).unwrap().pop().unwrap();
    let bob = sim.load_engine(&sim.saved_engine("bob").unwrap()).unwrap();
    assert!(bob.open(sim.store("server").unwrap(), &e).is_none());
}

#[test]
fn split_brain_converges_on_the_winner() {
    let mut sim = SimBuilder::new(4)
        .mls()
        .backup_server("backup")
        .member("alice", Role::Member)
        .member("bob", Role::Member)
        .member("dave", Role::Member)
        .member("erin", Role::Member)
        .pending("dave")
        .pending("erin")
        .build();
    settle(&mut sim);
    let start = open_epoch(&sim, "owner").unwrap();

    sim.partition(&[
        &["server", "owner", "alice", "dave"],
        &["backup", "bob", "erin"],
    ])
    .unwrap();
    sim.run(5);
    // Each side changes membership and sequences its own Commit: the
    // primary server on one side, the backup server on the other.
    sim.add_member("owner", "dave").unwrap();
    sim.add_member("backup", "erin").unwrap();
    sim.run(200);
    let g = general(&sim);
    assert_eq!(open_epoch(&sim, "owner"), Some(start + 1));
    assert_eq!(open_epoch(&sim, "bob"), Some(start + 1));
    assert_ne!(
        sim.engine("owner").unwrap().chain(g),
        sim.engine("bob").unwrap().chain(g)
    );
    let losing = [
        ("bob", "from the losing side"),
        ("bob", "bob again, still losing"),
        ("erin", "erin, added on the losing side"),
    ];
    for (who, text) in losing {
        post(&mut sim, who, "general", text);
    }
    post(&mut sim, "alice", "general", "from the winning side");
    sim.run(60);
    for (_, text) in losing {
        assert!(reads(&sim, "bob", "general", text));
    }
    let log = sim.channel("general").unwrap();
    let originals = sim.log_entries("bob", &log).unwrap().len();

    sim.heal();
    settle(&mut sim);
    // One chain: the primary's Commit won; the backup side rolled back
    // and its Commit adding erin was proposed again on top.
    let chain = sim.engine("owner").unwrap().chain(g);
    for who in ["server", "backup", "alice", "bob", "dave", "erin"] {
        assert_eq!(sim.engine(who).unwrap().chain(g), chain, "{who}");
    }
    assert!(open_epoch(&sim, "erin").is_some(), "erin re-added");
    assert!(open_epoch(&sim, "dave").is_some());
    // Losing-branch secrets are kept for 72 hours.
    let (_, orphaned) = sim.engine("bob").unwrap().secret_count();
    assert!(orphaned > 0);
    // Bob and erin sealed their losing-side messages again on the winning
    // branch (decided 21 Dec 2026): one re-post each, and everyone
    // reads every message exactly once, the losing side included (which
    // can open both copies).
    let entries = sim.log_entries("server", &log).unwrap().len();
    assert_eq!(entries, originals + 1 + losing.len(), "one re-post each");
    let readers = ["server", "backup", "owner", "alice", "bob", "dave", "erin"];
    let check = |sim: &Sim, when: &str| {
        for who in readers {
            for (_, text) in losing {
                assert_eq!(times(sim, who, "general", text), 1, "{who} {when}: {text}");
            }
            assert_eq!(
                times(sim, who, "general", "from the winning side"),
                1,
                "{who} {when}"
            );
            let v = sim.view(who, &log).unwrap().unwrap();
            assert_eq!(v.hidden, 0, "{who} {when}: nothing unreadable left");
            assert_eq!(v.superseded, losing.len(), "{who} {when}");
        }
    };
    check(&sim, "before the cutoff");

    sim.pass_time(FORK_WINDOW_MS + 3_600_000);
    sim.run(5);
    let (_, orphaned) = sim.engine("bob").unwrap().secret_count();
    assert_eq!(orphaned, 0);
    check(&sim, "after the cutoff");
    // Nothing more was re-posted.
    settle(&mut sim);
    let after = sim.log_entries("server", &log).unwrap();
    assert_eq!(
        after
            .iter()
            .filter(|e| e.entry().kind == pooch_wire::Kind::MESSAGE)
            .count(),
        entries
    );
}

#[test]
fn sequencer_failover() {
    let mut sim = SimBuilder::new(5)
        .mls()
        .backup_server("backup")
        .member("admin", Role::Admin)
        .member("alice", Role::Member)
        .member("dave", Role::Member)
        .member("erin", Role::Member)
        .pending("dave")
        .pending("erin")
        .build();
    settle(&mut sim);
    let by_backup = sim.orders_by("owner", "backup").unwrap();

    // Primary down: the next server sequences.
    sim.crash("server", true).unwrap();
    sim.add_member("owner", "dave").unwrap();
    settle(&mut sim);
    assert!(open_epoch(&sim, "dave").is_some());
    assert!(sim.orders_by("owner", "backup").unwrap() > by_backup);

    // No server: the highest-ranked admin device (the owner) sequences.
    sim.crash("backup", true).unwrap();
    let by_owner = sim.orders_by("alice", "owner").unwrap();
    sim.add_member("admin", "erin").unwrap();
    settle(&mut sim);
    assert!(open_epoch(&sim, "erin").is_some());
    assert!(sim.orders_by("alice", "owner").unwrap() > by_owner);
    post(&mut sim, "erin", "general", "hello without servers");
    settle(&mut sim);
    assert!(reads(&sim, "alice", "general", "hello without servers"));

    // Servers come back and catch up from saved state.
    sim.restart("server").unwrap();
    sim.restart("backup").unwrap();
    settle(&mut sim);
    assert!(reads(&sim, "server", "general", "hello without servers"));
}

/// What a joiner reads: (last week's message, this week's message from
/// before the add, a message after it).
fn joiner_history(policy: HistoryPolicy, seed: u64) -> (bool, bool, bool) {
    let mut sim = SimBuilder::new(seed)
        .mls()
        .history(policy)
        .member("alice", Role::Member)
        .member("dave", Role::Member)
        .pending("dave")
        .build();
    settle(&mut sim);
    post(&mut sim, "alice", "general", "old news");
    settle(&mut sim);
    // A new week (and the weekly self-update Commit): a new period.
    sim.skip_clock(WEEK_MS);
    settle(&mut sim);
    post(&mut sim, "alice", "general", "this week's news");
    settle(&mut sim);
    sim.add_member("owner", "dave").unwrap();
    settle(&mut sim);
    post(&mut sim, "alice", "general", "welcome dave");
    settle(&mut sim);
    (
        reads(&sim, "dave", "general", "old news"),
        reads(&sim, "dave", "general", "this week's news"),
        reads(&sim, "dave", "general", "welcome dave"),
    )
}

#[test]
fn joiner_history_follows_the_setting() {
    // Every joiner gets the period current at its add (decided
    // 21 Dec 2026); older periods follow the setting.
    assert_eq!(
        joiner_history(HistoryPolicy::FromJoin, 6),
        (false, true, true)
    );
    assert_eq!(
        joiner_history(HistoryPolicy::Everything, 7),
        (true, true, true)
    );
}

/// Adds don't hold senders back: a member who hasn't synced the Commit
/// adding someone still seals to the epoch before it. The server grants
/// every joiner that epoch's current-period key (decided 21 Dec
/// 2026), so the joiner reads it; an agent without history permission
/// still gets nothing older.
#[test]
fn a_joiner_reads_a_message_sealed_before_the_sender_saw_the_add() {
    let no_history = AgentCaps {
        can_read_history: false,
        ..AgentCaps::all()
    };
    let mut sim = SimBuilder::new(14)
        .mls()
        .member("alice", Role::Member)
        .member("bob", Role::Member)
        .agent_with("late", "alice", no_history)
        .pending("late")
        .build();
    settle(&mut sim);
    post(&mut sim, "alice", "general", "last week's chatter");
    settle(&mut sim);
    sim.skip_clock(WEEK_MS);
    settle(&mut sim);
    let epoch = open_epoch(&sim, "owner").unwrap();

    // Bob is cut off before the add.
    sim.partition(&[&["bob"], &["server", "owner", "alice", "late"]])
        .unwrap();
    sim.run(5);
    sim.add_member("owner", "late").unwrap();
    sim.run(200);
    assert_eq!(open_epoch(&sim, "owner"), Some(epoch + 1));
    assert_eq!(open_epoch(&sim, "late"), Some(epoch + 1));
    assert_eq!(open_epoch(&sim, "bob"), Some(epoch));
    // Bob can still post, to the epoch before the add.
    sim.post("bob", "general", "sent before bob saw the add")
        .unwrap();
    sim.run(5);

    sim.heal();
    settle(&mut sim);
    let log = sim.channel("general").unwrap();
    let sealed_at = sim
        .log_entries("server", &log)
        .unwrap()
        .into_iter()
        .rev()
        .find(|e| e.entry().author == sim.identity("bob").unwrap())
        .and_then(|e| e.entry().epoch);
    assert_eq!(sealed_at, Some(epoch), "sealed before the add's epoch");
    assert!(reads(
        &sim,
        "late",
        "general",
        "sent before bob saw the add"
    ));
    // One key: this week's, of the epoch before the add. Last week's
    // period stays closed to an agent without history permission.
    assert_eq!(sim.engine("late").unwrap().history_key_count(), 1);
    assert!(!reads(&sim, "late", "general", "last week's chatter"));
    let v = sim.view("late", &log).unwrap().unwrap();
    assert_eq!(v.hidden, 1, "only last week's message is hidden");
    post(&mut sim, "alice", "general", "new chatter");
    settle(&mut sim);
    assert!(reads(&sim, "late", "general", "new chatter"));
}

#[test]
fn agents_read_only_what_caps_allow() {
    let mut sim = SimBuilder::new(8)
        .mls()
        .channel("ops")
        .member("alice", Role::Member)
        .agent("bot", "alice")
        .build();
    settle(&mut sim);
    sim.restrict("owner", "ops", Some(&["owner", "alice"]))
        .unwrap();
    settle(&mut sim);
    let ops = sim.channel("ops").unwrap();
    let kind = sim.group_of("alice", &ops).unwrap();
    assert!(matches!(kind, GroupKind::Channel(_)));
    post(&mut sim, "alice", "ops", "restricted plans");
    post(&mut sim, "alice", "general", "open chatter");
    settle(&mut sim);
    assert!(reads(&sim, "owner", "ops", "restricted plans"));
    assert!(reads(&sim, "server", "ops", "restricted plans"));
    // The agent is in the open channel's group but not the restricted one.
    assert!(reads(&sim, "bot", "general", "open chatter"));
    assert!(!reads(&sim, "bot", "ops", "restricted plans"));
    assert!(sim.engine("bot").unwrap().epoch(kind).is_none());
    assert!(sim.post("bot", "ops", "let me in").is_err());
}

/// Each channel has its own group (decided 21 Dec 2026), so an
/// agent scoped to one open channel is a leaf of that channel's group
/// only, and never holds a key for another open channel.
#[test]
fn a_narrow_agent_reads_only_its_open_channels() {
    let mut sim = SimBuilder::new(9)
        .mls()
        .channel("random")
        .member("alice", Role::Member)
        .member("bob", Role::Member)
        .agent("bot", "alice")
        .pending("bot")
        .build();
    settle(&mut sim);
    let general_log = sim.channel("general").unwrap();
    let random_log = sim.channel("random").unwrap();
    // An admin caps the agent to #general before it joins.
    let bot = sim.identity("bot").unwrap();
    sim.act(
        "owner",
        Body::AgentCap(AgentCap {
            agent: bot,
            caps: AgentCaps {
                channels: ChannelScope::Only(vec![general_log]),
                ..AgentCaps::all()
            },
        }),
    )
    .unwrap();
    post(&mut sim, "alice", "random", "random before the bot");
    settle(&mut sim);
    sim.add_member("owner", "bot").unwrap();
    settle(&mut sim);
    let random = GroupKind::Channel(random_log);
    assert!(open_epoch(&sim, "bot").is_some(), "in #general's group");
    assert!(sim.engine("bot").unwrap().epoch(random).is_none());
    assert!(
        !sim.engine("owner")
            .unwrap()
            .leaves(random)
            .iter()
            .any(|l| l.identity == bot),
        "never a leaf of #random's group"
    );

    post(&mut sim, "alice", "general", "for everyone");
    post(&mut sim, "bob", "random", "not for the bot");
    settle(&mut sim);
    assert!(reads(&sim, "bot", "general", "for everyone"));
    assert!(!reads(&sim, "bot", "random", "not for the bot"));
    assert!(sim.post("bot", "random", "let me in").is_err());
    // Its keys open nothing in #random: no secret, no grant.
    let engine = sim.engine("bot").unwrap();
    let store = sim.store("bot").unwrap();
    for e in sim.log_entries("server", &random_log).unwrap() {
        assert!(engine.open(store, &e).is_none());
    }
    // Full members read every open channel.
    for who in ["owner", "alice", "bob", "server"] {
        assert!(reads(&sim, who, "general", "for everyone"), "{who}");
        assert!(reads(&sim, who, "random", "not for the bot"), "{who}");
        assert!(reads(&sim, who, "random", "random before the bot"), "{who}");
    }
}

#[test]
fn dm_group_has_only_its_members() {
    let mut sim = SimBuilder::new(10)
        .mls()
        .member("alice", Role::Member)
        .member("bob", Role::Member)
        .member("carol", Role::Member)
        .build();
    settle(&mut sim);
    let dm = sim.open_dm("alice", &["bob"]).unwrap();
    settle(&mut sim);
    let body = Body::Message(pooch_wire::body::Message {
        text: "just us".into(),
        ..Default::default()
    });
    match sim.post_body("alice", dm, body) {
        Ok(_) | Err(SimError::Queued(_)) => {}
        Err(e) => panic!("{e}"),
    }
    settle(&mut sim);
    assert_eq!(sim.texts("bob", &dm).unwrap(), vec!["just us".to_string()]);
    assert!(sim.texts("carol", &dm).unwrap().is_empty());
    // The server sequences the DM group but holds no key for it.
    assert!(sim.texts("server", &dm).unwrap().is_empty());
}

#[test]
fn stolen_device_revoke_removes_the_leaf() {
    let mut sim = SimBuilder::new(11)
        .mls()
        .member("alice", Role::Member)
        .device("alice-phone", "alice")
        .build();
    settle(&mut sim);
    let alice = sim.identity("alice").unwrap();
    let alice_leaves = |sim: &Sim| {
        sim.engine("owner")
            .unwrap()
            .leaves(general(sim))
            .iter()
            .filter(|l| l.identity == alice)
            .count()
    };
    assert_eq!(alice_leaves(&sim), 2, "each device is its own leaf");
    post(&mut sim, "alice-phone", "general", "from the phone");
    settle(&mut sim);
    assert!(reads(&sim, "owner", "general", "from the phone"));

    let stolen = sim.saved_engine("alice-phone").unwrap();
    sim.revoke_device("alice", "alice-phone").unwrap();
    settle(&mut sim);
    assert_eq!(alice_leaves(&sim), 1);
    post(&mut sim, "alice", "general", "phone was stolen");
    settle(&mut sim);
    let thief = sim.load_engine(&stolen).unwrap();
    let log = sim.channel("general").unwrap();
    let last = sim.log_entries("server", &log).unwrap().pop().unwrap();
    assert!(thief.open(sim.store("server").unwrap(), &last).is_none());
    assert!(reads(&sim, "owner", "general", "phone was stolen"));
}

/// The statuses of `who`'s entries in #general, as the server sees them.
fn statuses_of(sim: &Sim, who: &str) -> Vec<EntryStatus> {
    let (id, log) = (sim.identity(who).unwrap(), sim.channel("general").unwrap());
    let store = sim.store("server").unwrap();
    let all = sim.log_entries("server", &log).unwrap();
    let theirs = all.iter().filter(|e| e.author_identity() == id);
    theirs.map(|e| store.status(&e.id()).unwrap()).collect()
}

/// An agent has written five times in a row, and Alice wrote at the same
/// moment as the fifth: she sorts after it, but she hadn't seen it, so the
/// row isn't over. One more would count for nobody. It isn't signed, and
/// the agent is told.
#[test]
fn an_agent_signs_nothing_that_counts_for_nobody() {
    let mut sim = SimBuilder::new(31)
        .mls()
        .member("alice", Role::Member)
        .agent("bot", "owner")
        .build();
    settle(&mut sim);
    for i in 0..4 {
        post(&mut sim, "bot", "general", &format!("bot {i}"));
    }
    settle(&mut sim);
    sim.partition(&[&["server", "owner", "alice"], &["bot"]])
        .unwrap();
    post(&mut sim, "bot", "general", "bot 4");
    sim.run(5);
    post(&mut sim, "alice", "general", "at the same time");
    sim.heal();
    settle(&mut sim);
    let told = sim.post("bot", "general", "too many").is_err();
    settle(&mut sim);
    let all = statuses_of(&sim, "bot");
    assert!(all.iter().all(EntryStatus::is_accepted), "{all:?}");
    assert!(told);
    post(&mut sim, "alice", "general", "go on");
    settle(&mut sim);
    post(&mut sim, "bot", "general", "thanks");
    settle(&mut sim);
    for who in ["server", "owner", "alice", "bot"] {
        assert!(reads(&sim, who, "general", "thanks"), "{who}");
        assert!(!reads(&sim, who, "general", "too many"), "{who}");
    }
}

/// Alice asks the owner's agent something at the same moment as her own
/// agent writes its fifth entry in a row. Her agent has to wait for a
/// person, but the other one answers: it leaves out the full row.
#[test]
fn an_agents_full_row_does_not_silence_the_others() {
    let mut sim = SimBuilder::new(47)
        .mls()
        .member("alice", Role::Member)
        .agent("noisy", "alice")
        .agent("bot", "owner")
        .build();
    settle(&mut sim);
    for i in 0..4 {
        post(&mut sim, "noisy", "general", &format!("noise {i}"));
    }
    settle(&mut sim);
    sim.partition(&[&["server", "owner", "alice", "bot"], &["noisy"]])
        .unwrap();
    post(&mut sim, "noisy", "general", "noise 4");
    post(&mut sim, "alice", "general", "bot, are you there?");
    sim.run(5);
    sim.heal();
    settle(&mut sim);
    assert!(sim.post("noisy", "general", "too many").is_err());
    for i in 0..5 {
        sim.post("bot", "general", &format!("yes {i}")).unwrap();
        settle(&mut sim);
    }
    assert!(sim.post("bot", "general", "one too many").is_err());
    let all = statuses_of(&sim, "bot");
    assert_eq!(all.len(), 5);
    assert!(all.iter().all(EntryStatus::is_accepted), "{all:?}");
    assert!(reads(&sim, "alice", "general", "yes 4"));
}

/// An agent wrote six messages on a branch that lost, with its owner in
/// between. Sealed again they are six in a row. The sixth waits until a
/// person has written; it isn't signed again at every step for good.
#[test]
fn an_agents_reposts_come_to_an_end() {
    let mut sim = SimBuilder::new(32)
        .mls()
        .member("alice", Role::Member)
        .agent("bot", "owner")
        .build();
    settle(&mut sim);
    sim.partition(&[&["server", "alice"], &["owner", "bot"]])
        .unwrap();
    sim.skip_clock(8 * 24 * 3_600_000);
    sim.run(60);
    let mut texts = Vec::new();
    for i in 0..6 {
        if i == 3 {
            post(&mut sim, "owner", "general", "go on");
            sim.run(5);
        }
        texts.push(format!("bot {i}"));
        post(&mut sim, "bot", "general", &texts[i]);
        sim.run(5);
    }
    sim.heal();
    sim.run(200);
    let len = sim.store("bot").unwrap().len();
    sim.run(200);
    assert_eq!(sim.store("bot").unwrap().len(), len);
    settle(&mut sim);
    let all = statuses_of(&sim, "bot");
    assert!(all.iter().all(EntryStatus::is_accepted), "{all:?}");
    post(&mut sim, "alice", "general", "and?");
    settle(&mut sim);
    let log = sim.channel("general").unwrap();
    for who in ["server", "owner", "alice", "bot"] {
        let there = sim.texts(who, &log).unwrap();
        for t in &texts {
            assert_eq!(there.iter().filter(|x| *x == t).count(), 1, "{who}: {t}");
        }
    }
}

/// The owner's app made and followed a Commit while it was alone, and then
/// lost its log, but not its keys. Nobody has that Commit any more, so
/// waiting for it is no use.
#[test]
fn a_commit_that_nobody_has_any_more_holds_nobody_up() {
    let mut sim = SimBuilder::new(33)
        .mls()
        .member("alice", Role::Member)
        .member("bob", Role::Member)
        .build();
    settle(&mut sim);
    let g = general(&sim);
    let chain = |sim: &Sim, who: &str| sim.engine(who).unwrap().chain(g);
    sim.partition(&[&["server", "alice", "bob"], &["owner"]])
        .unwrap();
    // The server goes nowhere meanwhile: only the owner's clock moves.
    sim.set_clock_ahead("owner", 8 * 24 * 3_600_000).unwrap();
    sim.run(60);
    assert_eq!(chain(&sim, "owner").len(), chain(&sim, "server").len() + 1);
    sim.set_clock_ahead("owner", 0).unwrap();
    sim.crash("owner", false).unwrap();
    sim.heal();
    sim.restart("owner").unwrap();
    settle(&mut sim);
    for who in ["owner", "alice"] {
        post(&mut sim, who, "general", &format!("{who} is here"));
    }
    settle(&mut sim);
    for who in ["server", "owner", "alice", "bob"] {
        assert!(reads(&sim, who, "general", "owner is here"), "{who}");
        assert!(reads(&sim, who, "general", "alice is here"), "{who}");
    }
}

/// The same with a ban: that is lost with the log, but the Commit that took
/// Bob out isn't. Published again it would be wrong, since nobody has heard
/// of a ban: everybody else would refuse it, and the owner's app follow it.
#[test]
fn a_lost_ban_is_not_carried_out_by_the_owners_app_alone() {
    let mut sim = SimBuilder::new(34)
        .mls()
        .member("alice", Role::Member)
        .member("bob", Role::Member)
        .build();
    settle(&mut sim);
    let g = general(&sim);
    let chain = |sim: &Sim, who: &str| sim.engine(who).unwrap().chain(g);
    sim.partition(&[&["server", "alice", "bob"], &["owner"]])
        .unwrap();
    sim.ban("owner", "bob").unwrap();
    sim.run(100);
    assert_eq!(chain(&sim, "owner").len(), chain(&sim, "server").len() + 1);
    sim.crash("owner", false).unwrap();
    sim.heal();
    sim.restart("owner").unwrap();
    settle(&mut sim);
    let all = ["server", "owner", "alice", "bob"];
    for who in ["owner", "bob"] {
        post(&mut sim, who, "general", &format!("{who} is here"));
    }
    settle(&mut sim);
    for who in all {
        assert!(reads(&sim, who, "general", "owner is here"), "{who}");
        assert!(reads(&sim, who, "general", "bob is here"), "{who}");
    }
    // And a second ban is carried out.
    sim.ban("owner", "bob").unwrap();
    settle(&mut sim);
    post(&mut sim, "owner", "general", "without bob");
    settle(&mut sim);
    for who in all {
        let there = reads(&sim, who, "general", "without bob");
        assert_eq!(there, who != "bob", "{who}");
    }
}

/// The owner's log is lost, but the server has all of it. The connection
/// goes when only a part is back. The owner's app waits for the rest, and
/// doesn't take its own Commits for gone: it couldn't follow them again.
#[test]
fn a_log_that_is_only_partly_back_is_waited_for() {
    let mut sim = SimBuilder::new(36)
        .mls()
        .member("alice", Role::Member)
        .member("bob", Role::Member)
        .member("carl", Role::Member)
        .member("dora", Role::Member)
        .build();
    settle(&mut sim);
    let g = general(&sim);
    let community = sim.community();
    let chain = |sim: &Sim, who: &str| sim.engine(who).unwrap().chain(g);
    let apart: [&[&str]; 2] = [&["server", "alice"], &["owner"]];
    sim.partition(&apart).unwrap();
    for who in ["bob", "carl", "dora"] {
        sim.ban("owner", who).unwrap();
        sim.run(100);
    }
    let owners = chain(&sim, "owner");
    let [.., first, second, _] = owners[..] else {
        panic!("{owners:?}");
    };
    sim.heal();
    settle(&mut sim);
    assert_eq!(chain(&sim, "server"), owners);
    sim.partition(&apart).unwrap();
    sim.crash("owner", false).unwrap();
    sim.restart("owner").unwrap();
    // All that comes before the second of the three.
    let keys = sim.store("server").unwrap().key_log();
    let mut back = sim.log_entries("server", &community).unwrap();
    let key_entries = sim.log_entries("server", &keys).unwrap();
    back.extend(key_entries.into_iter().take_while(|e| e.id() != second));
    for e in &back {
        let _ = sim.inject("owner", e);
    }
    sim.run(100);
    assert!(chain(&sim, "owner").ends_with(&[first]));
    sim.heal();
    settle(&mut sim);
    assert_eq!(chain(&sim, "server"), owners);
    post(&mut sim, "owner", "general", "all there again");
    settle(&mut sim);
    assert!(reads(&sim, "alice", "general", "all there again"));
}

/// Signs `body` for the key log as `who`, citing `auth_heads` of the
/// membership log. (An app cites all it knows; a changed one what it likes.)
fn signed_citing(sim: &mut Sim, who: &str, body: &Body, auth_heads: &[EntryId]) -> SignedEntry {
    let c = sim.community();
    let store = sim.store(who).unwrap();
    let keys = store.key_log();
    let parents = store.heads(&keys);
    let author = sim.author_mut(who).unwrap();
    author.sign(c, keys, body, &parents, auth_heads, pooch_sim::T0)
}

/// Bob, an admin, lets Eve in, and she makes a Commit that the server
/// orders. Then the owner's ban of Bob comes, from before he did that: Eve
/// never was a member. Her Commit stays where it is in the chain all the
/// same, or the server would stand behind it for good.
#[test]
fn a_commit_by_somebody_who_never_counted_still_stands() {
    let mut sim = SimBuilder::new(37)
        .mls()
        .member("alice", Role::Member)
        .member("bob", Role::Admin)
        .member("carl", Role::Member)
        .member("eve", Role::Member)
        .pending("eve")
        .build();
    settle(&mut sim);
    let g = general(&sim);
    let c = sim.community();
    sim.partition(&[&["server", "alice", "bob", "carl", "eve"], &["owner"]])
        .unwrap();
    let before = sim.store("server").unwrap().heads(&c);
    let start = sim.now();
    sim.add_member("bob", "eve").unwrap();
    while open_epoch(&sim, "eve").is_none() {
        sim.step();
    }
    let body = sim.rogue_commit("eve", g, &[], None).unwrap();
    let hers = sim.key_entry("eve", &body).unwrap();
    while !sim.engine("server").unwrap().chain(g).contains(&hers) {
        sim.step();
        assert!(sim.now() < start + 150, "too late for the ban");
    }
    let bob = sim.identity("bob").unwrap();
    let ban = Body::Ban(Ban {
        target: bob,
        reason: None,
    });
    let owner = sim.author_mut("owner").unwrap();
    let ban = owner.sign(c, c, &ban, &before, &[], pooch_sim::T0);
    sim.inject("alice", &ban).unwrap();
    sim.run(400);
    let server = sim.store("server").unwrap();
    assert!(server.contains(&ban.id()), "the server didn't take the ban");
    let state = server.membership().state();
    assert!(!state.is_member(&sim.identity("eve").unwrap()));
    // Nobody with a say in it is there but the server.
    let e = sim.engine("server").unwrap();
    assert!(e.chain(g).contains(&hers));
    assert_eq!(e.epoch(g), Some(e.chain(g).len() as u64));
    assert_eq!(e.leaves(g).len(), 4, "server, owner, alice and carl");
    // What a device has applied changes nothing about what counts.
    let view = server.membership();
    let seqs = pooch_group::roster::sequencers(view, &view.state());
    let all = server.key_entries().iter().map(|e| e.id()).collect();
    let (one, other) = (KeyLog::read(server), KeyLog::read_for(server, &seqs, &all));
    assert!(!server.status(&hers).unwrap().is_accepted());
    assert!(one.commits.contains_key(&hers), "it is ordered");
    for slot in one.slots.keys().chain(other.slots.keys()) {
        assert_eq!(one.ranked(slot, &seqs), other.ranked(slot, &seqs));
    }
}

/// The same without a server: Bob ordered Eve's Commit himself, and his
/// order falls with him. The owner's app has applied it, and orders it
/// again.
#[test]
fn a_commit_by_somebody_who_never_counted_still_stands_without_a_server() {
    let mut sim = SimBuilder::new(49)
        .mls()
        .without_server()
        .member("alice", Role::Member)
        .member("bob", Role::Admin)
        .member("eve", Role::Member)
        .pending("eve")
        .build();
    settle(&mut sim);
    let g = general(&sim);
    let c = sim.community();
    let before = sim.store("owner").unwrap().heads(&c);
    sim.partition(&[&["alice", "bob", "eve"], &["owner"]])
        .unwrap();
    sim.add_member("bob", "eve").unwrap();
    while open_epoch(&sim, "eve").is_none() {
        sim.step();
    }
    // Hers comes in a piece of its own, as a large one does.
    let Ok(Body::MlsCommit(made)) = sim.rogue_commit("eve", g, &[], None) else {
        unreachable!()
    };
    let Blob::Inline(data) = made.commit.clone() else {
        unreachable!()
    };
    let piece = KeyBlob { data };
    let commit = Blob::Parts(vec![piece.address()]);
    sim.key_entry("eve", &Body::KeyBlob(piece)).unwrap();
    let body = Body::MlsCommit(MlsCommit { commit, ..made });
    let hers = sim.key_entry("eve", &body).unwrap();
    sim.run(60);
    let chain = |sim: &Sim, who: &str| sim.engine(who).unwrap().chain(g);
    assert!(chain(&sim, "bob").contains(&hers));
    sim.heal();
    // (Eve can't apply it herself: her app doesn't know that she made it.)
    sim.run(100);
    assert!(chain(&sim, "owner").contains(&hers));
    let by_owner = sim.orders_by("owner", "owner").unwrap();
    let ban = Body::Ban(Ban {
        target: sim.identity("bob").unwrap(),
        reason: None,
    });
    let owner = sim.author_mut("owner").unwrap();
    let ban = owner.sign(c, c, &ban, &before, &[], pooch_sim::T0);
    sim.inject("owner", &ban).unwrap();
    sim.run(200);
    let state = sim.store("alice").unwrap().membership().state();
    assert!(!state.is_member(&sim.identity("eve").unwrap()));
    assert!(sim.orders_by("owner", "owner").unwrap() > by_owner);
    for who in ["owner", "alice"] {
        assert!(chain(&sim, who).contains(&hers), "{who}");
        assert_eq!(sim.engine(who).unwrap().leaves(g).len(), 2, "{who}");
    }
    post(&mut sim, "owner", "general", "just us two");
    sim.run(50);
    assert!(reads(&sim, "alice", "general", "just us two"));
}

/// The apps of Alice and Carl are alone, and nobody orders the Commit that
/// Alice's makes. Carl publishes the same bytes under his name, and that is
/// ordered. Everybody else refuses it, since it isn't his, so Alice's app
/// must as well, although it could apply it.
#[test]
fn a_copy_of_ones_own_commit_is_refused() {
    let mut sim = SimBuilder::new(50)
        .mls()
        .member("alice", Role::Member)
        .member("carl", Role::Member)
        .build();
    settle(&mut sim);
    let g = general(&sim);
    sim.crash("server", true).unwrap();
    sim.crash("owner", true).unwrap();
    let before = sim.engine("alice").unwrap().chain(g);
    let slot = (
        g.group_ref(&sim.community()),
        before.len() as u64,
        before.last().copied(),
    );
    sim.skip_clock(8 * 24 * 3_600_000);
    let made = |sim: &Sim| {
        let store = sim.store("carl").unwrap();
        let id = KeyLog::read(store).candidates(&slot).first().copied()?;
        store.get(&id).cloned()
    };
    while made(&sim).is_none() {
        sim.step();
    }
    let hers = made(&sim).unwrap();
    assert_eq!(hers.author_identity(), sim.identity("alice").unwrap());
    let body = Body::decode(hers.entry().kind, &hers.entry().body).unwrap();
    let copy = sim.key_entry("carl", &body).unwrap();
    let order = Body::MlsOrder(MlsOrder {
        group: slot.0,
        epoch: slot.1,
        commit: copy,
    });
    let heads = sim.store("alice").unwrap().heads(&sim.community());
    let order = signed_citing(&mut sim, "server", &order, &heads);
    sim.inject("carl", &order).unwrap();
    sim.run(20);
    assert!(sim.store("alice").unwrap().contains(&order.id()));
    for who in ["alice", "carl"] {
        assert_eq!(sim.engine(who).unwrap().chain(g), before, "{who}");
    }
}

/// Whoever was out when they signed is out, whatever they cite.
#[test]
fn a_commit_by_somebody_who_was_out_does_not_count() {
    let mut sim = SimBuilder::new(38)
        .mls()
        .member("alice", Role::Member)
        .member("eve", Role::Member)
        .build();
    settle(&mut sim);
    let g = general(&sim);
    let epoch = sim.engine("eve").unwrap().chain(g).len() as u64;
    // She would put everybody out.
    let body = sim
        .rogue_commit("eve", g, &["owner", "server", "alice"], None)
        .unwrap();
    sim.partition(&[&["server", "owner", "alice"], &["eve"]])
        .unwrap();
    let before = sim.store("eve").unwrap().heads(&sim.community())[0];
    let ban = sim.ban("owner", "eve").unwrap();
    sim.run(200);
    let genesis = sim.genesis().id();
    // From before she was let in, and the ban itself. (With no heads at all
    // the store doesn't take it.)
    let none = signed_citing(&mut sim, "eve", &body, &[]);
    assert!(sim.inject("server", &none).is_err());
    for (heads, taken) in [(genesis, false), (ban, false), (before, true)] {
        let e = signed_citing(&mut sim, "eve", &body, &[heads]);
        // (A store without the door that a server has before it.)
        let mut store = sim.store("server").unwrap().clone();
        store.insert_signed(e.clone()).unwrap();
        // Before the server has ordered it, nobody works out an old state.
        let log = KeyLog::read(&store);
        assert_eq!(log.commits.contains_key(&e.id()), taken, "{heads:?}");
        assert_eq!(store.old_states(), 0);
        let now = store.heads(&sim.community());
        let order = Body::MlsOrder(MlsOrder {
            group: g.group_ref(&sim.community()),
            epoch,
            commit: e.id(),
        });
        let order = signed_citing(&mut sim, "server", &order, &now);
        store.insert_signed(order).unwrap();
        // It is listed now, but whether it was allowed is asked by who comes
        // to the slot (more of that in `ordered.rs`).
        let log = KeyLog::read(&store);
        assert_eq!(log.commits[&e.id()].counts, taken, "{heads:?}");
        assert_eq!(store.old_states(), 0);
        let mut server = sim
            .load_engine(&sim.saved_engine("server").unwrap())
            .unwrap();
        let key = sim.author("server").unwrap().key();
        server.step(&store, key, pooch_sim::T0 + sim.now() * 1000);
        let chain = server.chain(g);
        assert!(!chain.is_empty() && !chain.contains(&e.id()), "{heads:?}");
        assert_eq!(sim.inject("server", &e).is_ok(), taken, "{heads:?}");
    }
    // Somebody banned can always pretend not to have heard of it. That puts
    // nobody out.
    sim.heal();
    settle(&mut sim);
    for who in ["server", "owner", "alice"] {
        assert_eq!(sim.engine(who).unwrap().leaves(g).len(), 3, "{who}");
    }
}

/// Bob, an admin who isn't in the direct message, orders a Commit of his
/// own for its next slot. The server isn't in it either, but it can see
/// that he has no say there. It must not follow him, or it never orders the
/// real one.
#[test]
fn an_admin_outside_a_dm_cannot_block_it() {
    nobody_outside_blocks_a_dm(39, Role::Admin);
}

/// Nor can anybody else, with Commits that nobody will ever order: those in
/// the direct message don't wait for them.
#[test]
fn a_member_outside_a_dm_cannot_block_it() {
    nobody_outside_blocks_a_dm(41, Role::Member);
}

fn nobody_outside_blocks_a_dm(seed: u64, bob: Role) {
    let mut sim = SimBuilder::new(seed)
        .mls()
        .member("alice", Role::Member)
        .member("bob", bob)
        .member("carl", Role::Member)
        .device("carl2", "carl")
        .build();
    settle(&mut sim);
    let block = |sim: &mut Sim, dm: LogId, bytes: MlsCommit, prev: Option<EntryId>| {
        let group = GroupKind::Dm(dm).group_ref(&sim.community());
        let epoch = bytes.epoch;
        let junk = Body::MlsCommit(MlsCommit {
            group,
            prev,
            ..bytes
        });
        let commit = sim.key_entry("bob", &junk).unwrap();
        let order = MlsOrder {
            group,
            epoch,
            commit,
        };
        sim.key_entry("bob", &Body::MlsOrder(order)).unwrap();
    };
    // One that is open already: it goes on after a device is gone. What he
    // orders would be right if it were Alice's.
    let dm = sim.open_dm("alice", &["carl"]).unwrap();
    settle(&mut sim);
    let kind = GroupKind::Dm(dm);
    let Ok(Body::MlsCommit(good)) = sim.rogue_commit("alice", kind, &[], None) else {
        unreachable!()
    };
    let chain = sim.engine("alice").unwrap().chain(kind);
    block(&mut sim, dm, good.clone(), chain.last().copied());
    sim.run(50);
    assert_eq!(sim.engine("server").unwrap().chain(kind), chain);
    sim.revoke_device("carl", "carl2").unwrap();
    settle(&mut sim);
    post_in(&mut sim, "alice", dm, "without the old phone");
    settle(&mut sim);
    let there = sim.texts("carl", &dm).unwrap();
    assert_eq!(there, ["without the old phone"]);
    // And a new one, before anybody's first Commit.
    let dm = sim.open_dm("alice", &["owner"]).unwrap();
    while sim.store("bob").unwrap().get(&dm).is_none() {
        sim.step();
    }
    block(&mut sim, dm, MlsCommit { epoch: 0, ..good }, None);
    settle(&mut sim);
    post_in(&mut sim, "alice", dm, "hello owner");
    settle(&mut sim);
    assert_eq!(sim.texts("owner", &dm).unwrap(), ["hello owner"]);
}

fn post_in(sim: &mut Sim, who: &str, log: LogId, text: &str) {
    let body = Body::Message(Message {
        text: text.into(),
        ..Message::default()
    });
    match sim.post_body(who, log, body) {
        Ok(_) | Err(SimError::Queued(_)) => {}
        Err(e) => panic!("{who} could not post: {e}"),
    }
}

/// Alice makes a Commit as if she had never heard of Carl, who joined after
/// her: by what she cites he isn't wanted. But she builds on the Commit that
/// let him in, so she has heard of him.
#[test]
fn a_commit_cannot_go_back_to_an_older_membership() {
    let mut sim = SimBuilder::new(42)
        .mls()
        .member("alice", Role::Member)
        .member("bob", Role::Member)
        .member("carl", Role::Member)
        .pending("carl")
        .build();
    settle(&mut sim);
    let g = general(&sim);
    let before = sim.store("alice").unwrap().heads(&sim.community());
    sim.add_member("owner", "carl").unwrap();
    settle(&mut sim);
    assert!(open_epoch(&sim, "carl").is_some());
    let body = sim.rogue_commit("alice", g, &["carl"], None).unwrap();
    let hers = signed_citing(&mut sim, "alice", &body, &before);
    sim.inject("alice", &hers).unwrap();
    settle(&mut sim);
    for who in ["server", "owner", "alice", "bob", "carl"] {
        let chain = sim.engine(who).unwrap().chain(g);
        assert!(!chain.contains(&hers.id()), "{who}");
    }
    post(&mut sim, "alice", "general", "hello carl");
    settle(&mut sim);
    assert!(reads(&sim, "carl", "general", "hello carl"));
}

/// Bob lets Eve into a channel that is closed to others while the server is
/// away, and the owner bans her. When the server is back it hears of both at
/// once: Eve is in the group for a moment, but gets no more keys.
#[test]
fn somebody_banned_gets_no_history_any_more() {
    let mut sim = SimBuilder::new(43)
        .mls()
        .member("bob", Role::Admin)
        .member("carl", Role::Member)
        .member("eve", Role::Member)
        .build();
    settle(&mut sim);
    let g = general(&sim);
    sim.restrict("owner", "general", Some(&["owner", "bob", "carl"]))
        .unwrap();
    settle(&mut sim);
    sim.skip_clock(WEEK_MS);
    post(&mut sim, "carl", "general", "only for us");
    settle(&mut sim);
    let eve = sim.author("eve").unwrap().key().public();
    let server = sim.identity("server").unwrap();
    let grants = |sim: &Sim| {
        let grants = KeyLog::read(sim.store("server").unwrap()).grants;
        let hers = grants.values().filter(|g| g.device == eve);
        hers.filter(|g| g.author == server).count()
    };
    let before = grants(&sim);
    sim.partition(&[&["bob", "eve"], &["owner", "carl"], &["server"]])
        .unwrap();
    sim.restrict("bob", "general", Some(&["owner", "bob", "carl", "eve"]))
        .unwrap();
    sim.run(100);
    let leaves = sim.engine("bob").unwrap().leaves(g);
    assert!(leaves.iter().any(|l| l.device == eve));
    sim.ban("owner", "eve").unwrap();
    // All of it is there at the server's next step.
    let community = sim.community();
    let keys = sim.store("server").unwrap().key_log();
    for (who, log) in [("bob", community), ("owner", community), ("bob", keys)] {
        for e in sim.log_entries(who, &log).unwrap() {
            let _ = sim.inject("server", &e);
        }
    }
    sim.run(1);
    sim.heal();
    settle(&mut sim);
    assert_eq!(grants(&sim), before);
}

/// The channel is closed to Alice, who is still in the group for a moment.
/// What she commits then, knowing that, is refused by those in the group as
/// well, not only by those who can't check it.
#[test]
fn whoever_may_not_read_a_channel_commits_nothing_there() {
    let mut sim = SimBuilder::new(40)
        .mls()
        .member("alice", Role::Member)
        .member("bob", Role::Member)
        .build();
    settle(&mut sim);
    let g = general(&sim);
    let body = sim.rogue_commit("alice", g, &[], None).unwrap();
    let shut = sim
        .restrict("owner", "general", Some(&["owner", "bob"]))
        .unwrap();
    // Both reach the server at the same moment.
    let shut = sim.store("owner").unwrap().get(&shut).unwrap().clone();
    sim.inject("alice", &shut).unwrap();
    let hers = signed_citing(&mut sim, "alice", &body, &[shut.id()]);
    for e in [&shut, &hers] {
        sim.inject("server", e).unwrap();
    }
    settle(&mut sim);
    for who in ["server", "owner", "bob"] {
        let e = sim.engine(who).unwrap();
        assert!(!e.chain(g).contains(&hers.id()), "{who}");
        assert_eq!(e.leaves(g).len(), 3, "{who}");
    }
}

/// An app doesn't give up a Commit that it followed before it has lacked
/// nothing for ten seconds in a row: the server may have got it just before
/// the connection went, and not have said so yet.
#[test]
fn a_commit_is_given_up_after_ten_seconds_and_not_before() {
    let mut sim = SimBuilder::new(44)
        .mls()
        .member("alice", Role::Member)
        .build();
    settle(&mut sim);
    let g = general(&sim);
    // A store without the owner's next Commit, and an engine with it.
    let store = sim.store("owner").unwrap().clone();
    sim.partition(&[&["server", "alice"], &["owner"]]).unwrap();
    sim.set_clock_ahead("owner", 8 * 24 * 3_600_000).unwrap();
    sim.run(60);
    let before = sim.engine("server").unwrap().chain(g).len() as u64;
    assert_eq!(open_epoch(&sim, "owner"), Some(before + 1));
    let saved = sim.saved_engine("owner").unwrap();
    let mut e = sim.load_engine(&saved).unwrap();
    let key = sim.author("owner").unwrap().key();
    let start = pooch_sim::T0 + sim.now() * 1000;
    // (Second, whether nothing is missing, and whether it is given up.)
    for (at, whole, gone) in [
        (0, true, false),
        (9, true, false),
        (10, false, false),
        (11, true, false),
        (20, true, false),
        (21, true, true),
    ] {
        let now = start + at * 1000;
        e.nothing_missing(whole, now);
        e.step(&store, key, now);
        let epoch = if gone { before } else { before + 1 };
        assert_eq!(e.epoch(g), Some(epoch), "second {at}");
    }
}

/// Alice's app opens a group message and makes the first Commit for it
/// without a connection. Then her log is lost, but not her keys, and Dora
/// is banned. The old Commit lets Dora in, so nobody takes it any more: the
/// app has to make another, or Alice is alone in the group for good.
#[test]
fn a_first_commit_that_no_longer_fits_is_made_anew() {
    let mut sim = SimBuilder::new(45)
        .mls()
        .member("alice", Role::Member)
        .member("carl", Role::Member)
        .member("dora", Role::Member)
        .build();
    settle(&mut sim);
    let apart: [&[&str]; 3] = [&["alice"], &["carl"], &["server", "owner", "dora"]];
    sim.partition(&apart).unwrap();
    let dm = sim.open_dm("alice", &["carl", "dora"]).unwrap();
    let kind = GroupKind::Dm(dm);
    let opened = sim.store("alice").unwrap().get(&dm).unwrap().clone();
    let commits = |sim: &Sim| {
        let log = KeyLog::read(sim.store("alice").unwrap());
        let g = kind.group_ref(&sim.community());
        log.commits.values().filter(|c| c.group == g).count()
    };
    while commits(&sim) == 0 {
        sim.step();
    }
    sim.crash("alice", false).unwrap();
    sim.inject("server", &opened).unwrap();
    sim.ban("owner", "dora").unwrap();
    sim.run(20);
    sim.restart("alice").unwrap();
    sim.partition(&[&["carl"], &["alice", "server", "owner", "dora"]])
        .unwrap();
    sim.run(100);
    sim.heal();
    settle(&mut sim);
    post_in(&mut sim, "alice", dm, "hello carl");
    settle(&mut sim);
    assert_eq!(sim.texts("carl", &dm).unwrap(), ["hello carl"]);
}

/// The same, but the server has Alice's Commit and has ordered it. Back
/// again, her app hears of the ban before it hears of that. It must not
/// throw the Commit away yet: the group is there, she is in it for
/// everybody else, and nobody would let her in again.
#[test]
fn a_first_commit_that_the_server_has_is_not_made_anew() {
    let mut sim = SimBuilder::new(51)
        .mls()
        .member("alice", Role::Member)
        .member("carl", Role::Member)
        .member("dora", Role::Member)
        .build();
    settle(&mut sim);
    let dm = sim.open_dm("alice", &["carl", "dora"]).unwrap();
    let kind = GroupKind::Dm(dm);
    let g = kind.group_ref(&sim.community());
    let ordered = |sim: &Sim| {
        let log = KeyLog::read(sim.store("server").unwrap());
        log.orders.values().flatten().any(|o| o.group == g)
    };
    while !ordered(&sim) {
        sim.step();
    }
    assert!(sim.engine("alice").unwrap().chain(kind).is_empty());
    sim.crash("alice", false).unwrap();
    sim.ban("owner", "dora").unwrap();
    sim.run(50);
    sim.partition(&[&["alice"], &["server", "owner", "carl", "dora"]])
        .unwrap();
    sim.restart("alice").unwrap();
    let log = sim.community();
    let (genesis, all) = (sim.genesis().id(), sim.log_entries("server", &log).unwrap());
    for e in all.iter().filter(|e| e.id() != genesis) {
        sim.inject("alice", e).unwrap();
    }
    sim.run(1);
    sim.heal();
    settle(&mut sim);
    post_in(&mut sim, "alice", dm, "hello carl");
    post_in(&mut sim, "carl", dm, "hello alice");
    settle(&mut sim);
    for who in ["alice", "carl"] {
        assert_eq!(sim.texts(who, &dm).unwrap().len(), 2, "{who}");
    }
}

/// The apps of the owner and of Bob set up the same new channel, each
/// without the other. When those two meet, the owner's Commit counts, and
/// Bob's app goes into the owner's group. But the server heard of Bob's
/// first, from Alice, and orders that. So Bob's app has to go back to the
/// group that it made itself: nobody else can let it in there.
#[test]
fn whoever_made_a_group_finds_back_to_it() {
    let mut sim = SimBuilder::new(46)
        .mls()
        .member("alice", Role::Member)
        .member("bob", Role::Admin)
        .build();
    settle(&mut sim);
    sim.crash("server", true).unwrap();
    sim.partition(&[&["owner"], &["bob", "alice"], &["server"]])
        .unwrap();
    let create = Body::ChannelCreate(ChannelCreate {
        name: "new".into(),
        topic: String::new(),
    });
    let new = sim.act("owner", create).unwrap();
    let e = sim.store("owner").unwrap().get(&new).unwrap().clone();
    sim.inject("bob", &e).unwrap();
    sim.run(60);
    let g = GroupKind::Channel(new);
    let chain = |sim: &Sim, who: &str| sim.engine(who).unwrap().chain(g);
    let bobs = chain(&sim, "bob");
    assert_eq!((bobs.len(), chain(&sim, "owner").len()), (1, 1));
    assert_eq!(chain(&sim, "alice"), bobs);
    sim.partition(&[&["owner", "bob"], &["alice", "server"]])
        .unwrap();
    sim.run(60);
    assert_eq!(chain(&sim, "bob"), chain(&sim, "owner"));
    assert_ne!(chain(&sim, "bob"), bobs);
    sim.restart("server").unwrap();
    sim.run(60);
    assert_eq!(chain(&sim, "server")[0], bobs[0]);
    sim.heal();
    settle(&mut sim);
    for who in ["owner", "bob", "alice"] {
        post_in(&mut sim, who, new, &format!("{who} is here"));
    }
    settle(&mut sim);
    for who in ["server", "owner", "bob", "alice"] {
        assert_eq!(sim.texts(who, &new).unwrap().len(), 3, "{who}");
    }
}

/// Random churn (bans, re-adds, joins, role changes), partitions, faults
/// and crashes with real MLS; after healing, every group has one chain
/// that every wanted honest device is on, and every member reads every
/// other member's latest message.
///
/// MLS runs are far heavier than plain sync runs, so this takes one case
/// per ten of `PROPTEST_CASES` (at least one; default 4 cases).
#[test]
fn random_churn_converges_and_decrypts() {
    let n = pooch_sim::cases(40).div_ceil(10).max(1);
    let base = std::env::var("POOCH_SIM_SEED").ok();
    let list: Vec<u64> = if base.is_some() {
        seeds(0, 1)
    } else {
        let mut rng = SimRng::new(0x4D15);
        (0..n).map(|_| rng.next_u64()).collect()
    };
    let (mut commits, mut partitions, mut bans) = (0, 0, 0);
    for seed in list {
        let _g = SeedGuard::new("mls::random_churn_converges_and_decrypts", seed);
        let (c, p, b) = random_mls_run(seed);
        commits += c;
        partitions += p;
        bans += b;
    }
    eprintln!("{n} runs: {commits} commits, {partitions} partitions, {bans} bans");
}

fn random_mls_run(seed: u64) -> (usize, usize, usize) {
    let mut rng = SimRng::new(seed);
    let n_members = 2 + rng.index(3);
    let mut b = SimBuilder::new(seed).mls().mls_delay(3000);
    if rng.chance(500) {
        b = b.backup_server("backup");
    }
    let mut members = Vec::new();
    for i in 0..n_members {
        let name = format!("m{i}");
        let rank = if rng.chance(250) {
            Role::Admin
        } else {
            Role::Member
        };
        b = b.member(&name, rank);
        members.push(name);
    }
    b = b.member("late", Role::Member).pending("late");
    members.push("late".into());
    if rng.chance(400) {
        b = b.agent("bot", "owner");
    }
    let mut sim = b.build();
    let people: Vec<String> = sim
        .names()
        .into_iter()
        .filter(|n| n != "server" && n != "backup")
        .collect();
    let (mut partitions, mut bans, mut ops) = (0, 0, 0);
    for _ in 0..30 {
        let who = people[rng.index(people.len())].clone();
        match rng.below(100) {
            0..=34 => {
                let _ = sim.post(&who, "general", &format!("{who} at {}", sim.now()));
            }
            35..=49 if ops < 6 => {
                ops += 1;
                let target = members[rng.index(members.len())].clone();
                match rng.below(3) {
                    0 => bans += usize::from(sim.ban("owner", &target).is_ok()),
                    1 => drop(sim.add_member("owner", &target)),
                    _ => drop(sim.set_role("owner", &target, Role::Admin)),
                }
            }
            50..=57 => {
                partitions += 1;
                let names = sim.names();
                let groups = 2 + rng.index(2);
                let mut split: Vec<Vec<&str>> = vec![Vec::new(); groups];
                for n in &names {
                    split[rng.index(groups)].push(n);
                }
                let refs: Vec<&[&str]> = split.iter().map(|g| g.as_slice()).collect();
                let _ = sim.partition(&refs);
            }
            58..=65 => sim.heal(),
            66..=68 => sim.set_faults(Faults {
                drop_per_mille: rng.below(100) as u32,
                dup_per_mille: rng.below(50) as u32,
                min_delay: 1,
                max_delay: 1 + rng.below(3),
            }),
            69..=72 => {
                if sim.node(&who).is_ok_and(|n| n.is_up()) {
                    let _ = sim.crash(&who, rng.chance(500));
                }
            }
            73..=78 => {
                if sim.node(&who).is_ok_and(|n| !n.is_up()) {
                    let _ = sim.restart(&who);
                }
            }
            _ => sim.run(1 + rng.below(15)),
        }
        sim.step();
    }
    sim.heal();
    sim.set_faults(Faults::NONE);
    for n in sim.names() {
        if sim.node(&n).is_ok_and(|x| !x.is_up()) {
            let _ = sim.restart(&n);
        }
    }
    settle(&mut sim);

    // Everyone who may still post says something; everyone reads it.
    let mut said = Vec::new();
    for who in &people {
        let text = format!("final word from {who}");
        match sim.post(who, "general", &text) {
            Ok(_) | Err(SimError::Queued(_)) => said.push((who.clone(), text)),
            Err(_) => {}
        }
    }
    settle(&mut sim);
    let log = sim.channel("general").unwrap();
    let store = sim.store("server").unwrap();
    let state = store.membership().state();
    for reader in &people {
        let id = sim.identity(reader).unwrap();
        if !state.may_access(&id, &log)
            || sim.engine(reader).unwrap().epoch(general(&sim)).is_none()
        {
            continue;
        }
        let texts = sim.texts(reader, &log).unwrap();
        for (writer, text) in &said {
            assert!(
                texts.contains(text),
                "seed {seed:#x}: {reader} can't read {writer}'s latest message"
            );
        }
    }
    let commits = store
        .key_entries()
        .iter()
        .filter(|e| e.entry().kind == pooch_wire::Kind::MLS_COMMIT)
        .count();
    (commits, partitions, bans)
}

#[test]
fn malicious_commits_are_rejected() {
    let mut sim = SimBuilder::new(12)
        .mls()
        .member("alice", Role::Member)
        .member("bob", Role::Member)
        .member("carol", Role::Member)
        .pending("carol")
        .build();
    settle(&mut sim);
    let old_state = sim.saved_engine("alice").unwrap();
    // Move the group on an epoch.
    sim.add_member("owner", "carol").unwrap();
    settle(&mut sim);
    let epoch = open_epoch(&sim, "owner").unwrap();
    let g = general(&sim);
    let chain = sim.engine("owner").unwrap().chain(g);

    // 1. Alice removes bob with no log entry behind it and orders it
    //    herself: she is no sequencer, so no one applies it.
    let rogue = sim.rogue_commit("alice", g, &["bob"], None).unwrap();
    let id = sim.key_entry("alice", &rogue).unwrap();
    let Body::MlsCommit(c) = &rogue else {
        panic!("not a commit")
    };
    let forged = Body::MlsOrder(pooch_wire::body::MlsOrder {
        group: c.group,
        epoch: c.epoch,
        commit: id,
    });
    sim.key_entry("alice", &forged).unwrap();
    settle(&mut sim);
    assert_eq!(open_epoch(&sim, "owner"), Some(epoch));
    assert_eq!(sim.engine("bob").unwrap().chain(g), chain);

    // 2. A stale Commit (built at an old epoch, filed at the head slot),
    //    even when a sequencer orders it, is refused by every member.
    let stale = sim.rogue_commit("alice", g, &[], Some(&old_state)).unwrap();
    let id = sim.key_entry("alice", &stale).unwrap();
    let Body::MlsCommit(c) = &stale else {
        panic!("not a commit")
    };
    let order = Body::MlsOrder(pooch_wire::body::MlsOrder {
        group: c.group,
        epoch: c.epoch,
        commit: id,
    });
    sim.key_entry("server", &order).unwrap();
    settle(&mut sim);
    assert_eq!(open_epoch(&sim, "owner"), Some(epoch));
    assert_eq!(sim.engine("alice").unwrap().chain(g), chain);
    post(&mut sim, "alice", "general", "still fine");
    settle(&mut sim);
    assert!(reads(&sim, "bob", "general", "still fine"));
    // And the next valid Commit goes on top.
    sim.ban("owner", "bob").unwrap();
    settle(&mut sim);
    assert!(open_epoch(&sim, "owner").unwrap() > epoch);
}
