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

/// An admin can make so many long statements at once that they don't fit
/// one write. Nobody is stuck with that, and what was replaced before it was
/// written isn't written at all.
#[test]
fn many_long_statements_are_written_in_parts() {
    use pooch_log::StatementChange;
    use pooch_wire::Hash;
    use pooch_wire::statement::{HeadsStatement, LogHeads, StatementDelta};
    let dir = tempfile::tempdir().unwrap();
    let c = MemCommunity::new(dir.path(), "pack", 10).unwrap();
    let host_dir = c.host_dir.clone();
    drop(c);
    let (mut profile, _) = pooch_core::profile::Profile::open(&host_dir).unwrap();
    let before = profile.statements_kept();
    let c = Hash([2; 32]);
    let heads: Vec<Hash> = (0..122_000_u32)
        .map(|n| {
            let mut b = [0; 32];
            b[..4].copy_from_slice(&n.to_be_bytes());
            Hash(b)
        })
        .collect();
    let mut changes = Vec::new();
    for seq in 1..=36 {
        let logs = vec![LogHeads {
            log: Hash([1; 32]),
            heads: heads.clone(),
        }];
        let s = HeadsStatement::sign(&profile.device, c, c, seq, None, logs);
        let d = StatementDelta::new(&s, None);
        changes.push(StatementChange::Keep(Box::new(d)));
        if seq % 2 == 0 {
            changes.push(StatementChange::Drop(s.id()));
        }
    }
    changes.extend(changes.clone());
    profile.persist_statements(changes).unwrap();
    // Together more than a write may have.
    assert_eq!(profile.statements_kept(), before + 18);
}

/// What a statement names, `many` renamings of the owner's, each under 1,000
/// made-up logs: more than a write may have.
#[test]
fn no_single_list_ends_hosting() {
    use pooch_wire::body::{Body, ProfileSet};
    use pooch_wire::statement::{HeadsStatement, LogHeads};
    use pooch_wire::{Entry, Hash};
    let dir = tempfile::tempdir().unwrap();
    let mut c = MemCommunity::new(dir.path(), "pack", 10).unwrap();
    let host_dir = c.host_dir.clone();
    let owner = c.node("owner").unwrap().core.profile();
    let (id, device) = (
        owner.config.identity_id().unwrap(),
        owner.device.duplicate(),
    );
    drop(c);
    let (mut profile, mut store) = pooch_core::profile::Profile::open(&host_dir).unwrap();
    let community = store.community();
    let mut known = store.heads(&community);
    for seq in 0..2_100 {
        let body = Body::ProfileSet(ProfileSet {
            name: format!("Ana {seq}"),
            avatar: None,
        });
        let e = Entry {
            community,
            log: community,
            kind: body.kind(),
            author: id,
            seq: 1_000 + seq,
            parents: known[known.len() - 1..].to_vec(),
            ts: 1_766_000_000_000 + seq,
            body: body.encode(),
            ..Entry::default()
        }
        .sign(&device);
        store.insert(e.bytes()).unwrap();
        known.push(e.id());
    }
    let mut logs: Vec<LogHeads> = (0..999_u32)
        .map(|n| {
            let mut b = [9; 32];
            b[..4].copy_from_slice(&n.to_be_bytes());
            let heads = known.clone();
            LogHeads {
                log: Hash(b),
                heads,
            }
        })
        .collect();
    logs.push(LogHeads {
        log: community,
        heads: store.heads(&community),
    });
    store.enable_statement_journal();
    store.add_statement(HeadsStatement::sign(&device, community, id, 1, None, logs));
    let changes = store.take_statement_changes();
    profile.persist_statements(changes).unwrap();
}

/// The host gets a statement that lists too much and refuses it. It still
/// knows that there is one after a start, and also whose word is gone.
#[test]
fn what_wasnt_taken_in_is_known_after_a_start() {
    use pooch_log::{StatementAdded, StatementChange};
    use pooch_sync::{Message, NodeConfig, Role, SyncNode};
    use pooch_transport::{MAX_FRAME, PeerId};
    use pooch_wire::Hash;
    use pooch_wire::statement::{HeadsStatement, LogHeads, StatementDelta};
    let dir = tempfile::tempdir().unwrap();
    let mut c = MemCommunity::new(dir.path(), "pack", 12).unwrap();
    let host_dir = c.host_dir.clone();
    let owner = c.node("owner").unwrap().core.profile();
    let id = owner.config.identity_id().unwrap();
    let device = owner.device.duplicate();
    drop(c);
    let (mut profile, mut store) = pooch_core::profile::Profile::open(&host_dir).unwrap();
    let community = store.community();
    let row = |log, heads| LogHeads { log, heads };
    let mut logs = vec![row(community, store.heads(&community))];
    logs.extend((0..1_001_u32).map(|n| {
        let mut b = [9; 32];
        b[..4].copy_from_slice(&n.to_be_bytes());
        row(Hash(b), vec![Hash(b)])
    }));
    let s = HeadsStatement::sign(&device, community, id, 1, None, logs);
    store.enable_statement_journal();
    let me = profile.config.identity_id().unwrap();
    let cfg = NodeConfig::server(me, profile.device.duplicate());
    let (mut node, peer) = (SyncNode::from_store(cfg, store), PeerId([5; 32]));
    node.peer_up(peer);
    let (role, direct) = (Role::Member, false);
    let hello = Message::Hello {
        community,
        role,
        direct,
    };
    node.handle_frame(peer, &hello.encode());
    let whole = Message::Statement(Box::new(StatementDelta::new(&s, None))).encode();
    let of = pooch_crypto::hash_blake3(&whole);
    let pieces: Vec<&[u8]> = whole.chunks(MAX_FRAME - 64).collect();
    for (at, bytes) in pieces.iter().enumerate() {
        let part = Message::Part {
            of,
            at: at as u32,
            count: pieces.len() as u32,
            bytes: bytes.to_vec(),
        };
        node.handle_frame(peer, &part.encode());
    }
    assert!(!node.store().has_statement(&s.id()));
    let changes = node.take_statement_changes();
    profile.persist_statements(changes).unwrap();
    drop((node, profile));
    let open = || pooch_core::profile::Profile::open(&host_dir).unwrap();
    let (mut profile, store) = open();
    assert_eq!(store.missed_statement(&s.chain()), Some(1));
    // A device of theirs contradicted itself, and the proof is gone.
    assert!(store.statement_forks().is_empty());
    let forked = StatementChange::Forked(s.chain());
    profile.persist_statements(vec![forked]).unwrap();
    drop((profile, store));
    let (mut profile, store) = open();
    let chains = store.statement_forks().into_iter().map(|f| f.chain);
    assert_eq!(chains.collect::<Vec<_>>(), [s.chain()]);
    assert_eq!(store.missed_statement(&s.chain()), Some(1));
    // Everything that the owner had said was too much.
    let gone = StatementChange::Forgotten(id, None);
    profile.persist_statements(vec![gone]).unwrap();
    drop((profile, store));
    let (_, mut store) = open();
    let logs = vec![row(community, store.heads(&community))];
    let s = HeadsStatement::sign(&device, community, id, 1, None, logs);
    assert_eq!(store.add_statement(s), StatementAdded::Known);
}

/// If the number of its last statement couldn't be written, it isn't taken
/// for written.
#[test]
fn a_number_that_wasnt_written_is_written_the_next_time() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = MemCommunity::new(dir.path(), "pack", 32).unwrap();
    c.settle(1000).unwrap();
    let host_dir = c.host_dir.clone();
    drop(c);
    let (mut profile, store) = pooch_core::profile::Profile::open(&host_dir).unwrap();
    // As if it had never signed any.
    profile.config.stated = pooch_core::profile::Stated::default();
    profile.save_config().unwrap();
    let me = profile.config.identity_id().unwrap();
    let cfg = pooch_sync::NodeConfig::server(me, profile.device.duplicate());
    let mut node = pooch_sync::SyncNode::from_store(cfg, store);
    (1..50).for_each(|now| node.tick(now));
    let last = node.last_statement().unwrap().seq;
    // Something is in the way for a moment.
    let [file, aside] = ["profile.json", "profile.aside"].map(|f| host_dir.join(f));
    std::fs::rename(&file, &aside).unwrap();
    std::fs::create_dir_all(file.join("in the way")).unwrap();
    assert!(profile.note_stated(&node).is_err());
    std::fs::remove_dir_all(&file).unwrap();
    std::fs::rename(&aside, &file).unwrap();
    profile.note_stated(&node).unwrap();
    drop((node, profile));
    let (profile, _) = pooch_core::profile::Profile::open(&host_dir).unwrap();
    let upto = profile.config.stated.upto;
    assert!(upto >= last, "{upto} after {last}");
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

/// A server that nobody has listed yet signs statements that aren't kept.
/// Its numbers are remembered all the same.
#[test]
fn numbers_of_statements_that_arent_kept_are_remembered() {
    use pooch_sync::{NodeConfig, SyncNode};
    let dir = tempfile::tempdir().unwrap();
    let mut c = MemCommunity::new(dir.path(), "pack", 31).unwrap();
    let link = c.invite(None).unwrap();
    c.join("bob", &link, None).unwrap();
    c.settle(1000).unwrap();
    let (host_dir, store) = (c.host_dir.clone(), c.host.store().clone());
    let bob = c.node("bob").unwrap().core.profile();
    let (bob, device) = (bob.config.identity_id().unwrap(), bob.device.duplicate());
    drop(c);
    let (mut profile, _) = pooch_core::profile::Profile::open(&host_dir).unwrap();
    let mut node = SyncNode::from_store(NodeConfig::server(bob, device), store);
    (1..50).for_each(|now| node.tick(now));
    let last = node.last_statement().unwrap();
    assert!(!node.store().has_statement(&last.id()));
    profile.note_stated(&node).unwrap();
    let stated = profile.config.stated;
    assert!(stated.lost && stated.upto >= last.seq, "{stated:?}");
}

/// The end of the host's file of statements is damaged, so it starts with
/// older ones. It doesn't use the numbers of the others again either.
#[test]
fn a_host_that_lost_its_last_statements_uses_no_number_twice() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = MemCommunity::new(dir.path(), "pack", 23).unwrap();
    let general = c.node("owner").unwrap().core.channel("general").unwrap();
    c.wait_can_post("owner", &general, 1000).unwrap();
    c.settle(1000).unwrap();
    let file = c.host_dir.join("statements.kv");
    let good = std::fs::read(&file).unwrap().len();
    for n in 0..5 {
        let core = &mut c.node("owner").unwrap().core;
        core.say(general, &format!("m{n}")).unwrap();
        c.settle(1000).unwrap();
    }
    let said = c.host.node().last_statement().unwrap().seq;
    let mut bytes = std::fs::read(&file).unwrap();
    assert!(bytes.len() > good + 100, "it was only added to");
    bytes[good + 50] ^= 1;
    std::fs::write(&file, bytes).unwrap();
    c.restart_host().unwrap();
    let kept = c.host.store().statements().map(|s| s.seq).max();
    assert!(kept.is_some_and(|k| k < said), "{kept:?} {said}");
    c.node("owner").unwrap().core.say(general, "last").unwrap();
    // It waits a moment first, in case somebody brings the others back.
    (0..150).for_each(|_| c.step().unwrap());
    c.settle(1000).unwrap();
    let now = c.host.node().last_statement().unwrap().seq;
    assert!(now > said, "{now} after {said}");
    let core = &c.node("owner").unwrap().core;
    assert!(core.store().statement_forks().is_empty());
    assert!(core.node().fork_proofs().is_empty());
}

/// The same for the owner's app, which signs statements while the server is
/// away.
#[test]
fn an_owner_who_lost_their_statements_uses_no_number_twice() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = MemCommunity::new(dir.path(), "pack", 29).unwrap();
    let general = c.node("owner").unwrap().core.channel("general").unwrap();
    c.wait_can_post("owner", &general, 1000).unwrap();
    let link = c.invite(None).unwrap();
    c.join("bob", &link, None).unwrap();
    c.settle(1000).unwrap();
    let alone = |c: &mut MemCommunity, text: &str| {
        c.cut("owner").unwrap();
        (0..100).for_each(|_| c.step().unwrap());
        c.node("owner")
            .unwrap()
            .core
            .set_profile(text, None)
            .unwrap();
        (0..100).for_each(|_| c.step().unwrap());
        c.reconnect("owner");
        c.settle(1000).unwrap();
    };
    alone(&mut c, "Olivia");
    let core = &c.nodes["owner"].core;
    let me = core.profile().device.public();
    let said = core.store().latest_statement_of(&me).unwrap().seq;
    assert!(c.host.store().latest_statement_of(&me).is_some());
    let file = core.profile().dir().join("statements.kv");
    std::fs::write(&file, b"").unwrap();
    c.restart("owner").unwrap();
    // Alone, it can't know what it had stated, and signs nothing. It does
    // after it was connected for a moment.
    alone(&mut c, "Olive");
    (0..150).for_each(|_| c.step().unwrap());
    alone(&mut c, "Ollie");
    let last = c.host.store().latest_statement_of(&me).unwrap().seq;
    assert!(last > said, "{last} after {said}");
    for store in [c.host.store(), c.nodes["bob"].core.store()] {
        assert!(store.statement_forks().is_empty());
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
