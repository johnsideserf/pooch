//! Deterministic end-to-end tests on the in-memory network: invite
//! refusals through the real join path, and persistence across restarts.
//! (The checkpoint scenario lives in `pooch-mcp`'s tests, so the agent can
//! act through the MCP tool layer.)

#![allow(clippy::unwrap_used)]

use std::collections::BTreeSet;

use pooch_core::CoreError;
use pooch_core::memnet::MemCommunity;
use pooch_invite::Invite;
use pooch_log::CommunityStore;
use pooch_wire::EntryId;

fn all_ids(store: &CommunityStore) -> BTreeSet<EntryId> {
    let mut ids: BTreeSet<EntryId> = store
        .membership()
        .entries()
        .iter()
        .map(|e| e.id())
        .collect();
    for l in store.content_logs() {
        if l == pooch_log::LogRef::Membership {
            continue;
        }
        let log = l.id(store.community());
        ids.extend(store.display_order(&log).unwrap_or_default());
    }
    ids
}

#[test]
fn forged_used_up_withdrawn_and_expired_invites_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = MemCommunity::new(dir.path(), "pack", 1).unwrap();

    // Forged: right community and host, a secret the host never issued.
    let good = c.invite(None).unwrap();
    let mut forged = Invite::from_link(&good).unwrap();
    forged.secret = pooch_invite::InviteSecret::generate().unwrap();
    let e = c.join("mallory", &forged.to_link(), None).unwrap_err();
    assert_eq!(e.code(), "invite.not_valid", "{e}");
    assert!(e.to_string().contains("didn't accept this invite"), "{e}");

    // Single use: the second person is turned away.
    let once = c.invite(Some(1)).unwrap();
    c.join("ann", &once, None).unwrap();
    let e = c.join("bea", &once, None).unwrap_err();
    assert_eq!(e.code(), "invite.used_up", "{e}");
    assert!(e.to_string().contains("already used"), "{e}");

    // Withdrawn.
    let w = c.invite(None).unwrap();
    assert!(c.host.revoke_invites().unwrap() >= 1);
    let e = c.join("cy", &w, None).unwrap_err();
    assert_eq!(e.code(), "invite.withdrawn", "{e}");
    assert!(e.to_string().contains("withdrew"), "{e}");

    // Expired: refused before connecting, in plain words.
    let mut old = Invite::from_link(&good).unwrap();
    old.expires_at = 1_700_000_000;
    let e = c.join("dee", &old.to_link(), None).unwrap_err();
    assert_eq!(e.code(), "invite.expired", "{e}");
    assert!(e.to_string().contains("expired on 2023-11-14"), "{e}");

    // A damaged link.
    let e = c
        .join("eve", "https://pooch.chat/i#AAAA", None)
        .unwrap_err();
    assert!(
        matches!(e, CoreError::Invite(_)) && !e.to_string().is_empty(),
        "{e}"
    );

    // Nobody refused got in.
    let state = c.host.store().membership().state();
    assert_eq!(state.members.len(), 3, "server, owner, ann");
}

#[test]
fn a_restarted_member_keeps_everything() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = MemCommunity::new(dir.path(), "pack", 5).unwrap();
    let link = c.invite(None).unwrap();
    c.join("bob", &link, None).unwrap();
    let general = c.node("bob").unwrap().core.channel("general").unwrap();
    c.wait_can_post("bob", &general, 1000).unwrap();
    c.node("bob")
        .unwrap()
        .core
        .say(general, "before restart")
        .unwrap();
    c.settle(1000).unwrap();
    let before = all_ids(c.node("bob").unwrap().core.store());
    c.go_offline("bob").unwrap();
    c.come_back("bob").unwrap();
    // Straight from disk, before any sync, keys included: bob still reads
    // the founding welcome (history) and its own message.
    assert_eq!(all_ids(c.node("bob").unwrap().core.store()), before);
    let messages = c.node("bob").unwrap().core.view(&general).unwrap().messages;
    // The server stamps its welcome in milliseconds, like everyone (the
    // host's invite clock counts seconds; the group engine must not).
    assert!(messages[0].ts > 1_000_000_000_000, "ts {}", messages[0].ts);
    let texts: Vec<String> = messages.into_iter().map(|m| m.text).collect();
    assert_eq!(texts, ["Welcome to pack!", "before restart"]);
    c.settle(1000).unwrap();
    c.wait_can_post("bob", &general, 1000).unwrap();
    let id = c
        .node("bob")
        .unwrap()
        .core
        .say(general, "after restart")
        .unwrap();
    c.settle(1000).unwrap();
    assert!(c.host.store().contains(&id));
}

#[test]
fn a_restarted_host_keeps_everything() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = MemCommunity::new(dir.path(), "pack", 9).unwrap();
    let general = c.node("owner").unwrap().core.channel("general").unwrap();
    c.wait_can_post("owner", &general, 1000).unwrap();
    let id = c.node("owner").unwrap().core.say(general, "hello").unwrap();
    c.settle(1000).unwrap();
    let ids = all_ids(c.host.store());
    let host_dir = c.host_dir.clone();
    drop(c);
    let (profile, store) = pooch_core::profile::Profile::open(&host_dir).unwrap();
    assert_eq!(all_ids(&store), ids);
    assert!(store.contains(&id));
    // The server's saved keys still open it.
    let view = pooch_core::group::Groups::load(&profile)
        .unwrap()
        .view(&store, &general)
        .unwrap();
    assert!(view.messages.iter().any(|m| m.text == "hello"));
}

#[test]
fn a_restarted_host_keeps_its_heads_statements() {
    // Spike 8: the host's statements anchor the community's order, so they
    // live on disk with its store, and it carries on the same chain.
    let dir = tempfile::tempdir().unwrap();
    let mut c = MemCommunity::new(dir.path(), "pack", 13).unwrap();
    let general = c.node("owner").unwrap().core.channel("general").unwrap();
    c.wait_can_post("owner", &general, 1000).unwrap();
    c.node("owner").unwrap().core.say(general, "hello").unwrap();
    c.settle(1000).unwrap();
    let kept = c.host.store().statement_ids();
    assert!(!kept.is_empty());
    let signer = c.host.store().statements().next().unwrap().signer;
    assert!(c.host.store().is_sequencer(&signer), "the host sequences");
    let last_seq = c.host.store().statements().map(|s| s.seq).max().unwrap();

    // A killed host reopens its profile from disk: the same statements.
    c.restart_host().unwrap();
    assert_eq!(c.host.store().statement_ids(), kept);

    // It goes on signing after the last statement it kept: no fork
    // anywhere.
    c.node("owner").unwrap().core.say(general, "again").unwrap();
    c.settle(1000).unwrap();
    let newest = c
        .host
        .store()
        .statements()
        .filter(|s| s.signer == signer)
        .map(|s| s.seq)
        .max()
        .unwrap();
    assert!(newest > last_seq);
    // Its numbers have no gap, so nothing can be put into one later.
    let mut told: Vec<_> = c.host.store().statements().collect();
    told.sort_by_key(|s| s.seq);
    let ids: Vec<_> = told.iter().map(|s| (s.seq, s.id())).collect();
    for s in told {
        let before = ids.iter().find(|(seq, _)| *seq + 1 == s.seq);
        assert!(before.is_none_or(|b| s.prev == Some(b.1)), "{}", s.seq);
    }
    assert!(newest < last_seq + 200, "{last_seq}, {newest}");
    assert!(c.host.store().statement_forks().is_empty());
    let owner = c.node("owner").unwrap().core.store();
    assert!(owner.statement_forks().is_empty());
    assert!(
        owner
            .statements()
            .any(|s| s.signer == signer && s.seq == newest)
    );
}

/// A statement that couldn't be written stays to be written: nothing may go
/// out before that. Otherwise the host uses its number again after a crash.
#[test]
fn a_statement_that_isnt_written_isnt_forgotten() {
    use pooch_log::StatementChange;
    use pooch_wire::Hash;
    use pooch_wire::statement::{HeadsStatement, LogHeads, StatementDelta};
    let dir = tempfile::tempdir().unwrap();
    let c = MemCommunity::new(dir.path(), "pack", 9).unwrap();
    let host_dir = c.host_dir.clone();
    drop(c);
    let (mut profile, _) = pooch_core::profile::Profile::open(&host_dir).unwrap();
    // More than fits one write.
    let heads = (0..2_100_000_u32).map(|n| {
        let mut b = [0; 32];
        b[..4].copy_from_slice(&n.to_be_bytes());
        Hash(b)
    });
    let logs = vec![LogHeads {
        log: Hash([1; 32]),
        heads: heads.collect(),
    }];
    let c = Hash([2; 32]);
    let s = HeadsStatement::sign(&profile.device, c, c, 1, None, logs);
    let keep = StatementChange::Keep(Box::new(StatementDelta::new(&s, None)));
    assert!(profile.persist_statements(vec![keep]).is_err());
    assert!(profile.persist_statements(Vec::new()).is_err());
}

/// The host's file of statements is gone, and the first who comes back has
/// only older ones. It doesn't use a number again that somebody else has.
#[test]
fn a_host_that_lost_its_statements_uses_no_number_twice() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = MemCommunity::new(dir.path(), "pack", 19).unwrap();
    let general = c.node("owner").unwrap().core.channel("general").unwrap();
    c.wait_can_post("owner", &general, 1000).unwrap();
    let link = c.invite(None).unwrap();
    c.join("bob", &link, None).unwrap();
    c.settle(1000).unwrap();
    c.wait_can_post("bob", &general, 1000).unwrap();
    let file = c.host_dir.join("statements.kv");
    let early = std::fs::read(&file).unwrap();
    // Bob hears more of them than the owner.
    c.cut("owner").unwrap();
    for n in 0..5 {
        let core = &mut c.node("bob").unwrap().core;
        core.say(general, &format!("m{n}")).unwrap();
        (0..40).for_each(|_| c.step().unwrap());
    }
    let mine = c.host.node().last_statement().unwrap().clone();
    c.cut("bob").unwrap();
    std::fs::write(&file, b"").unwrap();
    c.restart_host().unwrap();
    (0..100).for_each(|_| c.step().unwrap());
    assert!(c.host.node().last_statement().is_none(), "it signs nothing");
    // It got an old one back, and was killed before it signed anything.
    std::fs::write(&file, early).unwrap();
    c.restart_host().unwrap();
    c.reconnect("owner");
    let signs = |c: &MemCommunity| c.host.node().last_statement().is_some();
    c.run_until(1000, signs).unwrap();
    (0..100).for_each(|_| c.step().unwrap());
    let again = c.host.node().last_statement().unwrap().clone();
    assert!(again.seq > mine.seq, "{} {}", again.seq, mine.seq);
    c.reconnect("bob");
    c.settle(1000).unwrap();
    // And after another start it goes on from there, without a gap.
    let last = c.host.node().last_statement().unwrap().seq;
    c.restart_host().unwrap();
    c.settle(1000).unwrap();
    c.node("bob").unwrap().core.say(general, "last").unwrap();
    c.settle(1000).unwrap();
    let now = c.host.node().last_statement().unwrap().seq;
    assert!(now > last && now < last + 50, "{last} {now}");
    for name in ["owner", "bob"] {
        let core = &c.node(name).unwrap().core;
        assert!(core.store().statement_forks().is_empty(), "{name}");
        assert!(core.node().fork_proofs().is_empty(), "{name}");
    }
}

/// A host that is killed after any step whatever, again and again, while
/// people write and join, never signs two statements with one number and
/// never drops what it had stated.
#[test]
fn a_host_that_keeps_crashing_never_contradicts_itself() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = MemCommunity::new(dir.path(), "pack", 17).unwrap();
    let general = c.node("owner").unwrap().core.channel("general").unwrap();
    c.wait_can_post("owner", &general, 1000).unwrap();
    let link = c.invite(None).unwrap();
    c.join("bob", &link, None).unwrap();
    let mut said = 0;
    for n in 1..60 {
        if n % 4 == 0 {
            let _ = c.run_until(400, |c| c.ready("owner"));
            let core = &mut c.node("owner").unwrap().core;
            said += u32::from(core.say(general, &format!("m{n}")).is_ok());
        }
        for _ in 0..n % 13 {
            c.step().unwrap();
        }
        c.restart_host().unwrap();
    }
    assert!(said > 5, "{said}");
    c.settle(3000).unwrap();
    let id = c.node("owner").unwrap().core.say(general, "last").unwrap();
    c.settle(1000).unwrap();
    for name in ["owner", "bob"] {
        let core = &c.node(name).unwrap().core;
        assert!(core.store().contains(&id), "{name}");
        assert!(core.store().statement_forks().is_empty(), "{name}");
        assert!(core.node().fork_proofs().is_empty(), "{name}");
    }
    assert!(!c.host.node().lost_something());
}

#[test]
fn a_join_carries_a_real_key_package_and_gets_a_welcome() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = MemCommunity::new(dir.path(), "pack", 11).unwrap();
    let link = c.invite(None).unwrap();
    c.join("bob", &link, None).unwrap();
    let general = c.node("bob").unwrap().core.channel("general").unwrap();
    c.wait_can_post("bob", &general, 1000).unwrap();
    let bob = c.identity("bob").unwrap();
    // Bob's key package is in the server's key log, signed by bob.
    let kps = c
        .host
        .store()
        .key_entries()
        .into_iter()
        .filter(|e| e.entry().kind == pooch_wire::Kind::KEY_PACKAGE && e.entry().author == bob)
        .count();
    assert!(kps >= 1);
    // Bob, the owner and the server are leaves of #general's group.
    let id = c.node("bob").unwrap().core.say(general, "hi all").unwrap();
    c.settle(1000).unwrap();
    for name in ["owner", "bob"] {
        let v = c.node(name).unwrap().core.view(&general).unwrap();
        assert!(v.messages.iter().any(|m| m.id == id && m.text == "hi all"));
    }
    let v = c.host.groups().view(c.host.store(), &general).unwrap();
    assert!(v.messages.iter().any(|m| m.text == "hi all"));
}
