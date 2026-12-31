//! The persistent outbox (spike 5), end to end on the in-memory network
//! with real profiles on disk: offline posting, crashes mid-send, a post
//! held during a member removal, expiry and retry, and a random schedule
//! of offline periods, crashes and restarts.

#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;

use pooch_core::CoreError;
use pooch_core::group::Kill;
use pooch_core::memnet::MemCommunity;
use pooch_core::outbox::{OutboxState, Waiting};
use pooch_core::send::{Draft, MAX_BODY_BYTES, Posted, Target};
use pooch_transport_mem::SimRng;
use pooch_wire::{IdentityId, LogId};

fn draft(text: &str) -> Draft {
    Draft::Message {
        text: text.into(),
        reply_to: None,
        mentions: Vec::new(),
    }
}

fn queue(c: &mut MemCommunity, who: &str, log: LogId, text: &str) -> Result<Posted, CoreError> {
    c.node(who).unwrap().core.queue(log, draft(text))
}

/// Texts of `log` as `who` sees them, in display order.
fn texts(c: &mut MemCommunity, who: &str, log: &LogId) -> Vec<String> {
    c.node(who)
        .unwrap()
        .core
        .view(log)
        .map(|v| v.messages.into_iter().map(|m| m.text).collect())
        .unwrap_or_default()
}

/// Texts of `log` as the server reads it (it holds the keys of open and
/// restricted channels).
fn host_texts(c: &MemCommunity, log: &LogId) -> Vec<(IdentityId, String)> {
    c.host
        .groups()
        .view(c.host.store(), log)
        .map(|v| v.messages.into_iter().map(|m| (m.author, m.text)).collect())
        .unwrap_or_default()
}

fn outbox_empty(c: &MemCommunity, who: &str) -> bool {
    c.nodes.get(who).is_some_and(|n| n.core.outbox().is_empty())
}

fn offline(c: &MemCommunity, who: &str) -> bool {
    c.nodes
        .get(who)
        .is_some_and(|n| *n.core.auth() == pooch_core::member::AuthState::Offline)
}

fn community(seed: u64) -> (tempfile::TempDir, MemCommunity, LogId) {
    let dir = tempfile::tempdir().unwrap();
    let mut c = MemCommunity::new(dir.path(), "pack", seed).unwrap();
    let link = c.invite(None).unwrap();
    c.join("bob", &link, None).unwrap();
    let general = c.node("bob").unwrap().core.channel("general").unwrap();
    c.wait_can_post("bob", &general, 2000).unwrap();
    c.wait_can_post("owner", &general, 2000).unwrap();
    (dir, c, general)
}

#[test]
fn offline_posts_arrive_in_order_exactly_once() {
    let (_d, mut c, general) = community(21);
    c.cut("bob").unwrap();
    c.run_until(400, |c| offline(c, "bob")).unwrap();
    for i in 0..5 {
        let p = queue(&mut c, "bob", general, &format!("offline {i}")).unwrap();
        assert_eq!(p.entry, None, "nothing goes out while offline");
    }
    {
        let ob = c.node("bob").unwrap().core.outbox();
        let states: Vec<_> = ob.items().map(|i| i.state.clone()).collect();
        assert_eq!(states, vec![OutboxState::Queued; 5]);
        let first = ob.items().next().unwrap().id;
        assert_eq!(ob.waiting(first), Some(&Waiting::Offline));
    }
    // A restart while offline keeps them (they are on disk).
    c.restart("bob").unwrap();
    assert_eq!(c.node("bob").unwrap().core.outbox().items().count(), 5);
    c.reconnect("bob");
    c.run_until(3000, |c| outbox_empty(c, "bob")).unwrap();
    c.settle(2000).unwrap();
    let want: Vec<String> = (0..5).map(|i| format!("offline {i}")).collect();
    for who in ["owner", "bob"] {
        let got: Vec<String> = texts(&mut c, who, &general)
            .into_iter()
            .filter(|t| t.starts_with("offline"))
            .collect();
        assert_eq!(got, want, "{who}");
    }
}

#[test]
fn a_crash_mid_send_leaves_no_duplicate() {
    for (i, kill) in [Kill::BeforeSeal, Kill::BeforeOutboxDone]
        .into_iter()
        .enumerate()
    {
        let (_d, mut c, general) = community(31 + i as u64);
        c.node("bob").unwrap().core.groups_mut().kill_at(Some(kill));
        let e = queue(&mut c, "bob", general, "only once").unwrap_err();
        assert_eq!(e.code(), "test.crash", "{kill:?}: {e}");
        c.restart("bob").unwrap();
        c.run_until(3000, |c| outbox_empty(c, "bob")).unwrap();
        c.settle(2000).unwrap();
        let n = texts(&mut c, "owner", &general)
            .iter()
            .filter(|t| *t == "only once")
            .count();
        assert_eq!(n, 1, "{kill:?}");
        // And not hidden as a second, unreadable copy either.
        assert_eq!(
            c.node("owner").unwrap().core.view(&general).unwrap().hidden,
            0
        );
    }
}

#[test]
fn a_post_during_a_removal_waits_for_the_new_epoch() {
    let (_d, mut c, _general) = community(41);
    let link = c.invite(None).unwrap();
    c.join("carl", &link, None).unwrap();
    c.settle(2000).unwrap();
    let bob = c.identity("bob").unwrap();
    let carl = c.identity("carl").unwrap();
    let owner = c.node("owner").unwrap();
    let ops = owner.core.create_channel("ops", true).unwrap();
    owner
        .core
        .set_channel_members(ops, &[bob, carl], &[])
        .unwrap();
    c.settle(2000).unwrap();
    for who in ["owner", "bob", "carl"] {
        c.wait_can_post(who, &ops, 3000).unwrap();
    }
    queue(&mut c, "owner", ops, "before").unwrap();
    c.settle(2000).unwrap();
    assert_eq!(texts(&mut c, "carl", &ops), ["before"]);
    let epoch = |c: &MemCommunity| {
        let o = &c.nodes["owner"].core;
        o.groups().post_epoch(o.store(), &ops)
    };
    let old_epoch = epoch(&c);

    // The owner removes carl and posts at once: the post must wait.
    let owner = c.node("owner").unwrap();
    owner.core.set_channel_members(ops, &[], &[carl]).unwrap();
    let p = owner.core.queue(ops, draft("secret plans")).unwrap();
    assert_eq!(p.entry, None);
    assert_eq!(
        owner.core.outbox().waiting(p.item),
        Some(&Waiting::Removal),
        "held while the removal is pending"
    );
    c.run_until(3000, |c| outbox_empty(c, "owner")).unwrap();
    c.settle(2000).unwrap();
    let new_epoch = epoch(&c);
    assert!(new_epoch > old_epoch, "{old_epoch:?} -> {new_epoch:?}");
    assert_eq!(texts(&mut c, "bob", &ops), ["before", "secret plans"]);
    // Carl can't open it.
    assert!(!texts(&mut c, "carl", &ops).contains(&"secret plans".to_string()));
    // Nor can carl post there any more: refused in plain words.
    let e = queue(&mut c, "carl", ops, "hello?").unwrap_err();
    assert!(e.to_string().contains("You can't post in"), "{e}");
}

#[test]
fn an_expired_post_is_not_sent_until_retried() {
    let (_d, mut c, general) = community(51);
    c.cut("bob").unwrap();
    c.run_until(400, |c| offline(c, "bob")).unwrap();
    c.node("bob").unwrap().core.set_outbox_limit(30);
    let p = queue(&mut c, "bob", general, "late").unwrap();
    std::thread::sleep(std::time::Duration::from_millis(40));
    c.step().unwrap();
    let item = c
        .node("bob")
        .unwrap()
        .core
        .outbox()
        .get(p.item)
        .cloned()
        .unwrap();
    match &item.state {
        OutboxState::NotSent(why) => assert!(why.contains("couldn't reach the community"), "{why}"),
        other => panic!("{other:?}"),
    }
    // Still not sent after reconnecting: nothing is retried behind the
    // user's back.
    c.reconnect("bob");
    c.settle(2000).unwrap();
    assert!(!texts(&mut c, "owner", &general).contains(&"late".to_string()));
    let bob = c.node("bob").unwrap();
    bob.core
        .set_outbox_limit(pooch_core::outbox::DEFAULT_LIMIT_MS);
    bob.core.retry(p.item).unwrap();
    c.run_until(3000, |c| outbox_empty(c, "bob")).unwrap();
    c.settle(2000).unwrap();
    assert!(texts(&mut c, "owner", &general).contains(&"late".to_string()));
}

/// The longest text that fits, and one that doesn't: that is said before
/// anything is queued, not afterwards by a message that never goes out.
#[test]
fn a_text_that_is_too_long_is_refused_at_once_in_plain_words() {
    let (_d, mut c, general) = community(52);
    // (A few bytes go to what is around the text.)
    let longest = "é".repeat(MAX_BODY_BYTES / 2 - 8);
    let first = queue(&mut c, "bob", general, &longest).unwrap();
    c.run_until(3000, |c| outbox_empty(c, "bob")).unwrap();
    c.settle(2000).unwrap();
    assert!(texts(&mut c, "owner", &general).contains(&longest));

    let id = first.entry.unwrap();
    let long = "é".repeat(20 * 1024);
    let edit = |target| Draft::Edit {
        target,
        text: long.clone(),
    };
    let core = &mut c.node("bob").unwrap().core;
    let e = core.queue(general, draft(&long)).unwrap_err();
    assert!(e.to_string().contains("too long"), "{e}");
    let e = core.queue(general, edit(Target::Entry(id))).unwrap_err();
    assert!(e.to_string().contains("too long"), "{e}");
    assert!(core.outbox().is_empty());

    // Changing one that still waits, too.
    c.cut("bob").unwrap();
    c.run_until(400, |c| offline(c, "bob")).unwrap();
    let p = queue(&mut c, "bob", general, "short").unwrap();
    let core = &mut c.node("bob").unwrap().core;
    let e = core.queue(general, edit(Target::Queued(p.item)));
    assert!(e.unwrap_err().to_string().contains("too long"));
}

/// A post whose sending was interrupted, and which then waited too long,
/// never left this device: it can be thrown away.
#[test]
fn a_post_that_was_not_sent_can_always_be_discarded() {
    let (_d, mut c, general) = community(53);
    let core = &mut c.node("bob").unwrap().core;
    core.groups_mut().kill_at(Some(Kill::BeforeSeal));
    let e = queue(&mut c, "bob", general, "half-way").unwrap_err();
    assert_eq!(e.code(), "test.crash");
    c.cut("bob").unwrap();
    c.restart("bob").unwrap();
    let core = &mut c.node("bob").unwrap().core;
    core.set_outbox_limit(30);
    let item = core.outbox().items().next().unwrap().id;
    std::thread::sleep(std::time::Duration::from_millis(60));
    c.step().unwrap();
    let core = &mut c.node("bob").unwrap().core;
    let state = core.outbox().get(item).unwrap().state.clone();
    assert!(matches!(state, OutboxState::NotSent(_)), "{state:?}");
    core.discard(item).unwrap();
    assert!(core.outbox().is_empty());
    c.reconnect("bob");
    c.settle(2000).unwrap();
    assert!(!texts(&mut c, "owner", &general).contains(&"half-way".to_string()));
}

#[test]
fn edits_reactions_and_replies_to_queued_messages() {
    let (_d, mut c, general) = community(61);
    c.cut("bob").unwrap();
    c.run_until(400, |c| offline(c, "bob")).unwrap();
    let bob = c.node("bob").unwrap();
    let a = bob.core.queue(general, draft("frist")).unwrap().item;
    // Not sent yet: an edit rewrites it in place.
    let e = bob
        .core
        .queue(
            general,
            Draft::Edit {
                target: Target::Queued(a),
                text: "first".into(),
            },
        )
        .unwrap();
    assert_eq!(e.item, a);
    let gone = bob.core.queue(general, draft("oops")).unwrap().item;
    bob.core
        .queue(
            general,
            Draft::Delete {
                target: Target::Queued(gone),
            },
        )
        .unwrap();
    bob.core
        .queue(
            general,
            Draft::React {
                target: Target::Queued(a),
                emoji: "👍".into(),
                on: true,
            },
        )
        .unwrap();
    bob.core
        .queue(
            general,
            Draft::Message {
                text: "second".into(),
                reply_to: Some(Target::Queued(a)),
                mentions: Vec::new(),
            },
        )
        .unwrap();
    assert_eq!(bob.core.outbox().items().count(), 3);
    c.reconnect("bob");
    c.run_until(3000, |c| outbox_empty(c, "bob")).unwrap();
    c.settle(2000).unwrap();
    let v = c.node("owner").unwrap().core.view(&general).unwrap();
    let first = v.messages.iter().find(|m| m.text == "first").unwrap();
    assert!(!first.edited, "rewritten before sending, not edited");
    assert_eq!(first.reactions.get("👍").map(Vec::len), Some(1));
    let second = v.messages.iter().find(|m| m.text == "second").unwrap();
    assert_eq!(second.reply_to, Some(first.id));
    assert!(!v.messages.iter().any(|m| m.text == "oops"));

    // Once sent, an edit is an edit.
    let bob = c.node("bob").unwrap();
    bob.core
        .queue(
            general,
            Draft::Edit {
                target: Target::Entry(first.id),
                text: "first!".into(),
            },
        )
        .unwrap();
    c.run_until(3000, |c| outbox_empty(c, "bob")).unwrap();
    c.settle(2000).unwrap();
    let v = c.node("owner").unwrap().core.view(&general).unwrap();
    let first = v.messages.iter().find(|m| m.id == first.id).unwrap();
    assert!(first.edited && first.text == "first!");
}

/// The server's process dies after it has followed a Commit of its own and
/// saved the keys, but before the log is saved. Nobody else has that Commit.
/// The server must not wait for it, or nobody can join until the app of the
/// owner or an admin makes the next one.
#[test]
fn a_crash_before_the_log_is_saved_does_not_stop_the_server() {
    let (_d, mut c, general) = community(73);
    let link = c.invite(None).unwrap();
    c.join("carl", &link, None).unwrap();
    c.settle(2000).unwrap();
    let carl = c.identity("carl").unwrap();
    let owner = &mut c.node("owner").unwrap().core;
    owner.ban_member(carl, Default::default()).unwrap();
    c.host.groups_mut().kill_at(Some(Kill::BeforeLogSave));
    let mut crashed = false;
    for _ in 0..2000 {
        if let Err(e) = c.step() {
            assert_eq!(e.code(), "test.crash", "{e}");
            crashed = true;
            break;
        }
    }
    assert!(crashed, "the kill point was reached");
    // Nobody is there who could make the next Commit in its place.
    c.go_offline("owner").unwrap();
    c.restart_host().unwrap();
    let link = c.invite(None).unwrap();
    c.join("dora", &link, None).unwrap();
    c.wait_can_post("dora", &general, 3000).unwrap();
    queue(&mut c, "dora", general, "hello from dora").unwrap();
    c.run_until(3000, |c| outbox_empty(c, "dora")).unwrap();
    for _ in 0..200 {
        c.step().unwrap();
    }
    assert!(texts(&mut c, "bob", &general).contains(&"hello from dora".to_string()));
}

#[test]
fn a_crash_after_saving_mls_state_republishes_the_same_commit() {
    let (_d, mut c, _general) = community(71);
    let bob = c.identity("bob").unwrap();
    // The server is the first committer for channels: crash it right after
    // it saved a new MLS state and before the entries went out.
    c.host.groups_mut().kill_at(Some(Kill::AfterMlsSave));
    let owner = c.node("owner").unwrap();
    let ops = owner.core.create_channel("ops", true).unwrap();
    owner.core.set_channel_members(ops, &[bob], &[]).unwrap();
    let mut crashed = false;
    for _ in 0..2000 {
        match c.step() {
            Ok(()) => {}
            Err(e) => {
                assert_eq!(e.code(), "test.crash", "{e}");
                crashed = true;
                break;
            }
        }
    }
    assert!(crashed, "the kill point was reached");
    c.restart_host().unwrap();
    c.settle(3000).unwrap();
    for who in ["owner", "bob"] {
        c.wait_can_post(who, &ops, 3000).unwrap();
    }
    queue(&mut c, "bob", ops, "after the crash").unwrap();
    c.run_until(3000, |c| outbox_empty(c, "bob")).unwrap();
    c.settle(2000).unwrap();
    assert!(texts(&mut c, "owner", &ops).contains(&"after the crash".to_string()));
    // Nothing was committed twice from the same state: one Commit per
    // (author device, group, epoch, previous Commit).
    let mut seen: BTreeMap<_, pooch_wire::EntryId> = BTreeMap::new();
    for e in c.host.store().key_entries() {
        let f = e.entry();
        if f.kind != pooch_wire::Kind::MLS_COMMIT {
            continue;
        }
        let Ok(pooch_wire::body::Body::MlsCommit(m)) =
            pooch_wire::body::Body::decode(f.kind, &f.body)
        else {
            continue;
        };
        let key = (f.device, m.group, m.epoch, m.prev);
        if let Some(other) = seen.insert(key, e.id()) {
            panic!("two Commits from one state: {other:?} and {:?}", e.id());
        }
    }
}

/// The server restarts when everybody is up to date, so its last statement
/// still holds and it has nothing new to sign. Members who come back must
/// hear that statement all the same, or none of their posts would go out.
/// (Found in spike 9; the bug came with spike 8's saved statements.)
#[test]
fn posts_go_out_after_a_server_restart_with_nothing_new() {
    let (_d, mut c, general) = community(95);
    c.settle(2000).unwrap();
    for _ in 0..200 {
        c.step().unwrap();
    }
    c.restart_host().unwrap();
    // Once in a running app, once in one that restarted too.
    queue(&mut c, "bob", general, "running").unwrap();
    c.run_until(2000, |c| outbox_empty(c, "bob")).unwrap();
    c.settle(2000).unwrap();
    for _ in 0..200 {
        c.step().unwrap();
    }
    c.restart_host().unwrap();
    c.restart("bob").unwrap();
    queue(&mut c, "bob", general, "restarted").unwrap();
    c.run_until(2000, |c| outbox_empty(c, "bob")).unwrap();
}

/// "Caught up" (when the outbox may send, and when a command trusts what
/// it reads) must mean the server's statement arrived on *this*
/// connection. A running app that lost its connection still holds the
/// statement from before (statements are kept in memory, not on disk):
/// right after the new hello, before the server's heads arrive, that old
/// statement still looks complete. Checked at every tick after the
/// reconnect.
#[test]
fn caught_up_needs_a_statement_from_this_connection() {
    for seed in [91, 92, 93] {
        let (_d, mut c, _) = community(seed);
        c.settle(2000).unwrap();
        c.cut("bob").unwrap();
        c.run_until(400, |c| offline(c, "bob")).unwrap();
        assert!(
            !c.nodes["bob"].core.caught_up(),
            "seed {seed}: not while offline"
        );
        // Something happens while bob is away, and the server confirms it.
        let away = c
            .node("owner")
            .unwrap()
            .core
            .create_channel("away", false)
            .unwrap();
        c.run_until(2000, |c| c.nodes["owner"].core.server_has_ours())
            .unwrap();
        // Bob's connection comes back (same running process).
        c.reconnect("bob");
        let mut was_caught_up = false;
        for tick in 0..2000 {
            c.step().unwrap();
            let bob = &c.nodes["bob"].core;
            if bob.caught_up() {
                assert!(
                    bob.store().contains(&away),
                    "seed {seed}, tick {tick}: caught up without what the server had"
                );
                was_caught_up = true;
                break;
            }
        }
        assert!(was_caught_up, "seed {seed}: never caught up");
    }
}

#[test]
fn channel_and_dm_permissions() {
    let (_d, mut c, general) = community(81);
    let link = c.invite(None).unwrap();
    c.join("carl", &link, None).unwrap();
    c.settle(2000).unwrap();
    let bob = c.identity("bob").unwrap();
    let carl = c.identity("carl").unwrap();

    // Members can't make channels; refusals are plain words.
    let e = c
        .node("bob")
        .unwrap()
        .core
        .create_channel("mine", false)
        .unwrap_err();
    assert_eq!(e.to_string(), "Only admins can do that.", "{e}");
    let e = c
        .node("owner")
        .unwrap()
        .core
        .create_channel("bad name", false)
        .unwrap_err();
    assert!(e.to_string().contains("can't be a channel name"), "{e}");
    let e = c
        .node("owner")
        .unwrap()
        .core
        .set_channel_members(general, &[bob], &[])
        .unwrap_err();
    assert!(e.to_string().contains("is open"), "{e}");

    // A restricted channel: bob in, carl out.
    let owner = c.node("owner").unwrap();
    let ops = owner.core.create_channel("ops", true).unwrap();
    owner.core.set_channel_members(ops, &[bob], &[]).unwrap();
    c.settle(2000).unwrap();
    c.wait_can_post("bob", &ops, 3000).unwrap();
    queue(&mut c, "bob", ops, "ops only").unwrap();
    c.run_until(3000, |c| outbox_empty(c, "bob")).unwrap();
    c.settle(2000).unwrap();
    assert_eq!(texts(&mut c, "owner", &ops), ["ops only"]);
    // Carl doesn't see it listed, can't open it, can't post there.
    let carl_core = &c.node("carl").unwrap().core;
    assert!(!carl_core.channels().iter().any(|ch| ch.id == ops));
    assert!(!texts(&mut c, "carl", &ops).contains(&"ops only".to_string()));
    let e = queue(&mut c, "carl", ops, "let me in").unwrap_err();
    assert!(e.to_string().contains("you're not in it"), "{e}");

    // Rename keeps history.
    c.node("owner")
        .unwrap()
        .core
        .rename_channel(ops, "ops-team")
        .unwrap();
    c.settle(2000).unwrap();
    let bob_core = &c.node("bob").unwrap().core;
    assert_eq!(bob_core.find_log("#ops-team").unwrap(), ops);
    assert!(bob_core.find_log("ops").is_err());
    assert_eq!(texts(&mut c, "bob", &ops), ["ops only"]);

    // A DM between bob and carl; the owner can't read it.
    let bob_core = &mut c.node("bob").unwrap().core;
    let carl_label = format!("@{}", &carl.to_hex()[..8]);
    assert!(bob_core.find_log(&carl_label).is_err(), "no DM yet");
    let (dm, new) = bob_core.open_dm(&[carl]).unwrap();
    assert!(new);
    assert_eq!(bob_core.open_dm(&[carl]).unwrap(), (dm, false), "reused");
    assert_eq!(bob_core.find_log(&carl_label).unwrap(), dm);
    c.settle(2000).unwrap();
    c.wait_can_post("bob", &dm, 3000).unwrap();
    queue(&mut c, "bob", dm, "just us").unwrap();
    c.run_until(3000, |c| outbox_empty(c, "bob")).unwrap();
    c.settle(2000).unwrap();
    assert_eq!(texts(&mut c, "carl", &dm), ["just us"]);
    let owner_view = c.node("owner").unwrap().core.view(&dm);
    assert!(
        owner_view.as_ref().is_none_or(|v| v.messages.is_empty()),
        "{owner_view:?}"
    );
    assert!(host_texts(&c, &dm).is_empty(), "the server can't read DMs");
    let e = queue(&mut c, "owner", dm, "hi").unwrap_err();
    assert!(e.to_string().contains("you're not in it"), "{e}");
    let carl_core = &c.node("carl").unwrap().core;
    let listed = carl_core.channels();
    let entry = listed.iter().find(|ch| ch.id == dm).unwrap();
    assert!(entry.label.starts_with("@member-"), "{}", entry.label);
}

/// What the documents say about direct messages, as it is today: every
/// member's device gets who is in one, and the sealed messages with their
/// author and time. Only what they say stays closed. Here it is somebody who
/// joined afterwards. When that changes, this test has to go, and the words
/// in README.md, SECURITY.md and docs/threat-model.md with it.
#[test]
fn others_hold_a_dms_sealed_messages_and_know_who_is_in_it() {
    let (_d, mut c, _general) = community(83);
    let link = c.invite(None).unwrap();
    c.join("carl", &link, None).unwrap();
    c.settle(2000).unwrap();
    let (bob, carl) = (c.identity("bob").unwrap(), c.identity("carl").unwrap());
    let (dm, _) = c.node("bob").unwrap().core.open_dm(&[carl]).unwrap();
    c.settle(2000).unwrap();
    c.wait_can_post("bob", &dm, 3000).unwrap();
    queue(&mut c, "bob", dm, "just between us").unwrap();
    c.run_until(3000, |c| outbox_empty(c, "bob")).unwrap();
    c.join("dora", &link, None).unwrap();
    c.settle(2000).unwrap();

    let core = &c.node("dora").unwrap().core;
    let mut people = core.state().dms[&dm].clone();
    people.sort();
    let mut both = vec![bob, carl];
    both.sort();
    assert_eq!(people, both, "who is in it");
    let held = core.store().display_order(&dm).unwrap();
    assert_eq!(held.len(), 1, "the message itself, sealed");
    let e = core.store().get(&held[0]).unwrap();
    assert_eq!(e.entry().author, bob);
    assert!(e.entry().ts > 0);
    let words = b"just between us";
    assert!(!e.bytes().windows(words.len()).any(|w| w == words));
    assert!(texts(&mut c, "dora", &dm).is_empty());
}

/// A random schedule: two authors post in two channels while going
/// offline, coming back, crashing at the outbox kill points and
/// restarting. After everything heals, every queued message is delivered
/// exactly once, in per-author, per-channel order.
///
/// Each case runs a whole community with real profiles on disk and MLS,
/// so this takes one case per ten of `PROPTEST_CASES` (at least one;
/// default 4). Replay one with `POOCH_OUTBOX_SEED`.
#[test]
fn random_schedules_deliver_everything_once_in_order() {
    let cases = std::env::var("PROPTEST_CASES")
        .ok()
        .and_then(|v| v.parse::<u32>().ok())
        .unwrap_or(40)
        .div_ceil(10)
        .max(1);
    let seeds: Vec<u64> = match std::env::var("POOCH_OUTBOX_SEED") {
        Ok(s) => vec![s.parse().unwrap()],
        Err(_) => {
            let mut rng = SimRng::new(0x0B0C);
            (0..cases).map(|_| rng.next_u64()).collect()
        }
    };
    for seed in seeds {
        run_schedule(seed);
    }
}

fn run_schedule(seed: u64) {
    let mut rng = SimRng::new(seed);
    let (_d, mut c, general) = community(seed);
    let dev = c
        .node("owner")
        .unwrap()
        .core
        .create_channel("dev", false)
        .unwrap();
    c.settle(2000).unwrap();
    let authors = ["owner", "bob"];
    let logs = [general, dev];
    let mut written: BTreeMap<(String, usize), Vec<String>> = BTreeMap::new();
    let mut n = 0;
    for step in 0..40 {
        let who = authors[rng.index(2)];
        match rng.below(10) {
            0..=4 => {
                let li = rng.index(2);
                let text = format!("s{seed:x}-{n}");
                n += 1;
                written
                    .entry((who.to_string(), li))
                    .or_default()
                    .push(text.clone());
                match queue(&mut c, who, logs[li], &text) {
                    Ok(_) => {}
                    Err(e) if e.code() == "test.crash" => c.restart(who).unwrap(),
                    // Keys may still be catching up; queueing never fails for
                    // that, so anything else is a bug.
                    Err(e) => panic!("seed {seed} step {step}: {e}"),
                }
            }
            5 => {
                if c.is_cut(who) {
                    c.reconnect(who);
                } else {
                    c.cut(who).unwrap();
                }
            }
            6 => c.restart(who).unwrap(),
            7 => {
                let k = if rng.chance(500) {
                    Kill::BeforeSeal
                } else {
                    Kill::BeforeOutboxDone
                };
                c.node(who).unwrap().core.groups_mut().kill_at(Some(k));
            }
            _ => {
                for _ in 0..rng.range(1, 30) {
                    if let Err(e) = c.step() {
                        assert_eq!(e.code(), "test.crash", "seed {seed}: {e}");
                        restart_crashed(&mut c);
                    }
                }
            }
        }
    }
    // Heal: everyone back, no more kills.
    for who in authors {
        c.reconnect(who);
        c.node(who).unwrap().core.groups_mut().kill_at(None);
    }
    c.run_until(6000, |c| authors.iter().all(|w| outbox_empty(c, w)))
        .unwrap_or_else(|e| panic!("seed {seed}: {e}"));
    c.settle(3000).unwrap();
    for (li, log) in logs.iter().enumerate() {
        let seen = host_texts(&c, log);
        for who in authors {
            let id = c.identity(who).unwrap();
            let got: Vec<String> = seen
                .iter()
                .filter(|(a, t)| *a == id && t.starts_with('s'))
                .map(|(_, t)| t.clone())
                .collect();
            let want = written
                .get(&(who.to_string(), li))
                .cloned()
                .unwrap_or_default();
            assert_eq!(got, want, "seed {seed}: {who} in log {li}");
        }
    }
}

/// After a step failed with a simulated crash: restarts the node whose
/// kill point fired.
fn restart_crashed(c: &mut MemCommunity) {
    let fired: Vec<String> = c
        .nodes
        .iter()
        .filter(|(_, n)| !n.core.groups().kill_armed())
        .map(|(k, _)| k.clone())
        .collect();
    // Nodes with no kill set also count as "not armed"; restarting one of
    // them as well is harmless (it is a clean restart).
    for who in fired {
        c.restart(&who).unwrap();
    }
}
