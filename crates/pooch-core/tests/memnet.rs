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
    assert!(c.host.store().statement_forks().is_empty());
    let owner = c.node("owner").unwrap().core.store();
    assert!(owner.statement_forks().is_empty());
    assert!(
        owner
            .statements()
            .any(|s| s.signer == signer && s.seq == newest)
    );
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
