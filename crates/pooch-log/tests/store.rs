//! Store behaviour: structural validation on receipt, unknown kinds,
//! display order and channel views.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::*;
use pooch_crypto::AeadAlg;
use pooch_log::{CommunityStore, EntryStatus, InsertError, Invalid, LogRef, LogStatus};
use pooch_wire::body::*;
use pooch_wire::{Entry, Hash, Kind, WireError};

#[test]
fn missing_parents_are_reported_then_accepted() {
    let (mut w, owner) = World::new();
    let g = w.genesis();
    let community = w.community;
    let alice = w.sign(
        &key(10),
        Hash::ZERO,
        community,
        &Body::IdentityGenesis(IdentityGenesis::Server),
        &[g],
        &[],
        None,
        None,
    );
    let add = w.sign(
        &owner.key,
        owner.id,
        community,
        &Body::MemberAdd(MemberAdd {
            identity: alice.id(),
        }),
        &[alice.id()],
        &[],
        None,
        None,
    );
    assert_eq!(
        w.store.insert(add.bytes()),
        Err(InsertError::MissingDependencies(vec![alice.id()]))
    );
    assert!(!w.store.contains(&add.id()));
    w.store.insert(alice.bytes()).unwrap();
    let receipt = w.store.receive(add.bytes()).unwrap();
    assert!(receipt.inserted.new);
    assert_eq!(receipt.status, EntryStatus::Valid);
    // Receiving it again is harmless.
    assert!(!w.store.insert(add.bytes()).unwrap().new);
}

#[test]
fn content_needs_its_log_and_auth_heads() {
    let (mut w, _owner, _alice, _bob, carol, ch) = community();
    let unknown_channel = Hash([7; 32]);
    let msg = Body::Message(Message::default());
    let e = w.sign(
        &carol.key,
        carol.id,
        unknown_channel,
        &msg,
        &[],
        &[ch],
        None,
        None,
    );
    assert_eq!(
        w.store.insert(e.bytes()),
        Err(InsertError::MissingDependencies(vec![unknown_channel]))
    );
    let missing_head = Hash([8; 32]);
    let e = w.sign(
        &carol.key,
        carol.id,
        ch,
        &msg,
        &[],
        &[missing_head],
        None,
        None,
    );
    assert_eq!(
        w.store.insert(e.bytes()),
        Err(InsertError::MissingDependencies(vec![missing_head]))
    );
    let e = w.sign(&carol.key, carol.id, ch, &msg, &[], &[], None, None);
    assert_eq!(
        w.store.insert(e.bytes()),
        Err(InsertError::MissingAuthHeads)
    );
    // A parent from another log.
    let e = w.sign(&carol.key, carol.id, ch, &msg, &[ch], &[ch], None, None);
    assert_eq!(
        w.store.insert(e.bytes()),
        Err(InsertError::ParentInOtherLog(ch))
    );
}

#[test]
fn structural_rejections() {
    let (mut w, owner, alice, _bob, carol, ch) = community();
    let community = w.community;
    // Membership kinds in a channel, content kinds in the membership log.
    let ban_in_channel = w.sign(
        &alice.key,
        alice.id,
        ch,
        &World::ban_body(&carol),
        &[],
        &[ch],
        None,
        None,
    );
    assert_eq!(
        w.store.insert(ban_in_channel.bytes()),
        Err(InsertError::WrongLogForKind(Kind::BAN))
    );
    let msg_in_membership = w.sign(
        &carol.key,
        carol.id,
        community,
        &Body::Message(Message::default()),
        &[ch],
        &[],
        None,
        None,
    );
    assert_eq!(
        w.store.insert(msg_in_membership.bytes()),
        Err(InsertError::WrongLogForKind(Kind::MESSAGE))
    );
    // Membership entries cite parents, not auth_heads.
    let e = w.sign(
        &owner.key,
        owner.id,
        community,
        &World::ban_body(&carol),
        &[ch],
        &[ch],
        None,
        None,
    );
    assert_eq!(
        w.store.insert(e.bytes()),
        Err(InsertError::UnexpectedAuthHeads)
    );
    let e = w.sign(
        &owner.key,
        owner.id,
        community,
        &World::ban_body(&carol),
        &[],
        &[],
        None,
        None,
    );
    assert_eq!(w.store.insert(e.bytes()), Err(InsertError::NoParents));
    // Another community.
    let e = w.sign(
        &owner.key,
        owner.id,
        Hash([3; 32]),
        &World::ban_body(&carol),
        &[ch],
        &[],
        None,
        None,
    );
    let mut fields = e.entry().clone();
    fields.community = Hash([3; 32]);
    let foreign = fields.sign(&owner.key);
    assert_eq!(
        w.store.insert(foreign.bytes()),
        Err(InsertError::WrongCommunity)
    );
    // A second genesis.
    assert!(
        !w.store.insert(w.entries[0].bytes()).unwrap().new,
        "the genesis itself is already stored"
    );
    let g2 = Entry {
        kind: Kind::COMMUNITY_GENESIS,
        community,
        log: community,
        parents: vec![ch],
        body: w.entries[0].entry().body.clone(),
        ..Entry::default()
    }
    .sign(&owner.key);
    assert_eq!(
        w.store.insert(g2.bytes()),
        Err(InsertError::GenesisNotAllowed)
    );
}

#[test]
fn tampered_and_non_canonical_bytes_are_rejected() {
    let (mut w, _owner, _alice, _bob, carol, ch) = community();
    let e = w.sign(
        &carol.key,
        carol.id,
        ch,
        &Body::Message(Message::default()),
        &[],
        &[ch],
        None,
        None,
    );
    let mut bad = e.bytes().to_vec();
    let last = bad.len() - 1;
    bad[last] ^= 1;
    assert!(matches!(
        w.store.insert(&bad),
        Err(InsertError::Wire(WireError::Signature(_)))
    ));
    let mut long = e.bytes().to_vec();
    long.push(0);
    assert_eq!(
        w.store.insert(&long),
        Err(InsertError::Wire(WireError::TrailingBytes))
    );
    assert!(CommunityStore::new(e.bytes()).is_err());
}

#[test]
fn encrypted_bodies_are_not_accepted_in_spike_1() {
    let (w, _owner, _alice, _bob, carol, ch) = community();
    let mut store = w.store.clone();
    let mut fields = Entry {
        community: w.community,
        log: ch,
        kind: Kind::MESSAGE,
        author: carol.id,
        seq: 99,
        auth_heads: vec![ch],
        body: Body::Message(Message::default()).encode(),
        ..Entry::default()
    };
    fields.alg.aead = AeadAlg::ChaCha20Poly1305;
    let e = fields.clone().sign(&carol.key);
    assert_eq!(
        store.insert(e.bytes()),
        Err(InsertError::UnsupportedEncryption)
    );
    fields.alg.aead = AeadAlg::None;
    fields.epoch = Some(1);
    let e = fields.sign(&carol.key);
    assert_eq!(
        store.insert(e.bytes()),
        Err(InsertError::UnsupportedEncryption)
    );
}

/// Re-posts (decided 21 Dec 2026): one message shown per
/// `(author, origin)`; reactions to the superseded entry follow the shown
/// one; an origin only counts from the same author, with the same body
/// where the reader can open both; an origin the reader can't open is
/// superseded, not hidden.
#[test]
fn reposts_are_shown_once_and_cannot_hide_others() {
    use std::collections::HashMap;

    use pooch_log::Opened;
    use pooch_wire::envelope::Sealed;

    let (mut w, _owner, alice, bob, carol, ch) = community();
    let mut bodies: HashMap<pooch_wire::EntryId, Opened> = HashMap::new();
    let mut seal = |w: &mut World,
                    p: &Person,
                    body: Body,
                    origin: Option<pooch_wire::EntryId>,
                    readable: bool,
                    parents: &[pooch_wire::EntryId]| {
        let mut e = Entry {
            community: w.community,
            log: ch,
            kind: body.kind(),
            author: p.id,
            seq: 1_000 + w.entries.len() as u64,
            parents: parents.to_vec(),
            auth_heads: vec![ch],
            ts: T0 + 1_000 * w.entries.len() as u64,
            epoch: Some(1),
            body: Sealed {
                key_id: [0; 16],
                nonce: [0; 24],
                ciphertext: Vec::new(),
                refs: None,
            }
            .encode(),
            ..Entry::default()
        };
        e.alg.aead = AeadAlg::XChaCha20Poly1305;
        let e = e.sign(&p.key);
        w.entries.push(e.clone());
        let id = w.deliver(&e);
        if readable {
            bodies.insert(id, Opened { body, origin });
        }
        id
    };
    let msg = |t: &str| {
        Body::Message(Message {
            text: t.into(),
            ..Message::default()
        })
    };

    // Alice's message, sealed again; bob reacted to the first copy.
    let m1 = seal(&mut w, &alice, msg("hello"), None, true, &[]);
    let react = Body::React(React {
        target: m1,
        emoji: "👍".into(),
        on: true,
    });
    let r = seal(&mut w, &bob, react, None, true, &[m1]);
    let m1b = seal(&mut w, &alice, msg("hello"), Some(m1), true, &[r]);
    // A first copy this reader can't open (the winning side's view).
    let m2 = seal(&mut w, &alice, msg("lost"), None, false, &[m1b]);
    let m2b = seal(&mut w, &alice, msg("lost"), Some(m2), true, &[m2]);
    // Bob claims to re-post carol's message: it hides nothing.
    let c1 = seal(&mut w, &carol, msg("carol's"), None, true, &[m2b]);
    let forged = seal(&mut w, &bob, msg("forged"), Some(c1), true, &[c1]);
    // A "re-post" with a different body is a message of its own.
    let changed = seal(&mut w, &alice, msg("changed"), Some(m1), true, &[forged]);

    let opened = bodies.clone();
    let v = w
        .store
        .channel_view_with(&ch, &|e| opened.get(&e.id()).cloned())
        .unwrap();
    let texts: Vec<&str> = v.messages.iter().map(|m| m.text.as_str()).collect();
    assert_eq!(texts, ["hello", "lost", "carol's", "forged", "changed"]);
    assert_eq!(v.messages[0].id, m1b, "the re-post is the one shown");
    assert_eq!(v.messages[1].id, m2b);
    assert_eq!(
        v.messages[0].reactions.get("👍").map(Vec::len),
        Some(1),
        "the reaction to the first copy follows the re-post"
    );
    assert_eq!(v.superseded, 2);
    assert_eq!(v.hidden, 0);
    let _ = changed;
}

#[test]
fn unknown_optional_kind_is_stored_but_ignored() {
    let (mut w, _owner, _alice, _bob, carol, ch) = community();
    let e = Entry {
        community: w.community,
        log: ch,
        kind: Kind(1001),
        author: carol.id,
        seq: 500,
        auth_heads: vec![ch],
        body: vec![0x80],
        ..Entry::default()
    }
    .sign(&carol.key);
    let r = w.store.receive(e.bytes()).unwrap();
    assert_eq!(r.status, EntryStatus::Ignored);
    assert_eq!(w.store.log_status(), LogStatus::Ok);
    let hello = w.say(&carol, ch, "hi", &[e.id()], &[ch]);
    assert_eq!(w.status(&hello), EntryStatus::Valid);
    assert_eq!(w.store.channel_view(&ch).unwrap().messages.len(), 1);
}

/// A kind that this build doesn't know changes nothing by itself,
/// critical or not, in whatever log and whoever signed it. It would count
/// only above the community's level, and that is raised by its owner.
#[test]
fn an_unknown_critical_kind_blocks_nothing_by_itself() {
    let (mut w, owner, _alice, _bob, carol, ch) = community();
    let hello = w.say(&carol, ch, "hi", &[], &[ch]);
    let community = w.community;
    let entry = |by: &Person, log, parents, auth_heads| {
        Entry {
            community,
            log,
            kind: Kind(1000),
            author: by.id,
            seq: 500,
            parents,
            auth_heads,
            body: vec![0x80],
            ..Entry::default()
        }
        .sign(&by.key)
    };
    for e in [
        entry(&carol, ch, vec![hello], vec![ch]),
        entry(&carol, community, vec![ch], vec![]),
        entry(&owner, community, vec![ch], vec![]),
    ] {
        let r = w.store.receive(e.bytes()).unwrap();
        assert_eq!(r.status, EntryStatus::Ignored);
    }
    assert_eq!(w.store.log_status(), LogStatus::Ok);
    assert_eq!(w.status(&hello), EntryStatus::Valid);
    assert_eq!(w.store.channel_view(&ch).unwrap().messages.len(), 1);
}

/// What does stop an app that is too old. Every version reads
/// this entry, and judges it by rules that every version has.
#[test]
fn only_the_owner_raises_the_level_and_that_stops_an_older_app() {
    let (mut w, owner, alice, _bob, carol, ch) = community();
    let hello = w.say(&carol, ch, "hi", &[], &[ch]);
    let raise = |level| Body::ProtocolLevel(ProtocolLevel { level });
    for by in [&alice, &carol] {
        let id = w.mem(by, raise(99), &[ch]);
        let status = w.status(&id);
        assert!(matches!(status, EntryStatus::Invalid(_)), "{status:?}");
    }
    let same = w.mem(&owner, raise(pooch_wire::LEVEL), &[ch]);
    assert!(matches!(w.status(&same), EntryStatus::Invalid(_)));
    assert_eq!(w.store.log_status(), LogStatus::Ok);

    let next = pooch_wire::LEVEL + 1;
    w.mem(&owner, raise(next), &[ch]);
    assert_eq!(w.store.log_status(), LogStatus::NeedsUpdate(next));
    for id in [hello, ch] {
        assert_eq!(w.status(&id), EntryStatus::Blocked(next));
    }
    assert!(w.store.channel_view(&ch).is_none());
}

#[test]
fn display_order_is_topological_then_ts_then_id() {
    let (mut w, _owner, alice, bob, carol, ch) = community();
    // Three concurrent messages with chosen timestamps.
    let body = |t: &str| {
        Body::Message(Message {
            text: t.into(),
            ..Message::default()
        })
    };
    let m_late = w.sign(
        &alice.key,
        alice.id,
        ch,
        &body("late"),
        &[],
        &[ch],
        Some(T0 + 30),
        None,
    );
    let m_early = w.sign(
        &bob.key,
        bob.id,
        ch,
        &body("early"),
        &[],
        &[ch],
        Some(T0 + 10),
        None,
    );
    let m_tie = w.sign(
        &carol.key,
        carol.id,
        ch,
        &body("tie"),
        &[],
        &[ch],
        Some(T0 + 10),
        None,
    );
    // A reply that cites the late one but claims an even earlier ts.
    let reply = w.sign(
        &carol.key,
        carol.id,
        ch,
        &body("reply"),
        &[m_late.id()],
        &[ch],
        Some(T0),
        None,
    );
    for e in [&reply, &m_tie, &m_late, &m_early] {
        let _ = w.store.insert(e.bytes());
    }
    w.store.insert(reply.bytes()).unwrap();
    let order = w.store.display_order(&ch).unwrap();
    let (first_tie, second_tie) = if m_early.id() < m_tie.id() {
        (m_early.id(), m_tie.id())
    } else {
        (m_tie.id(), m_early.id())
    };
    assert_eq!(order, vec![first_tie, second_tie, m_late.id(), reply.id()]);
}

#[test]
fn edits_deletes_and_reactions() {
    let (mut w, owner, alice, bob, carol, ch) = community();
    let m = w.say(&carol, ch, "helo", &[], &[ch]);
    let edit = w.post(
        &carol,
        ch,
        Body::Edit(Edit {
            target: m,
            text: "hello".into(),
        }),
        &[m],
        &[ch],
    );
    let bad_edit = w.post(
        &bob,
        ch,
        Body::Edit(Edit {
            target: m,
            text: "pwned".into(),
        }),
        &[m],
        &[ch],
    );
    // An edit must cite its target in its causal past.
    let blind_edit = w.post(
        &carol,
        ch,
        Body::Edit(Edit {
            target: m,
            text: "blind".into(),
        }),
        &[],
        &[ch],
    );
    let react = |w: &mut World, p: &Person, on: bool, parents: &[pooch_wire::EntryId]| {
        w.post(
            p,
            ch,
            Body::React(React {
                target: m,
                emoji: "🐶".into(),
                on,
            }),
            parents,
            &[ch],
        )
    };
    let r1 = react(&mut w, &alice, true, &[edit]);
    let r2 = react(&mut w, &bob, true, &[edit]);
    let _r3 = react(&mut w, &bob, false, &[r2]);
    assert_eq!(w.status(&edit), EntryStatus::Valid);
    assert_eq!(
        w.status(&bad_edit),
        EntryStatus::Invalid(Invalid::NotAuthor)
    );
    assert_eq!(
        w.status(&blind_edit),
        EntryStatus::Invalid(Invalid::BadTarget)
    );

    let view = w.store.channel_view(&ch).unwrap();
    assert_eq!(view.log, LogRef::Channel(ch));
    assert_eq!(view.messages.len(), 1);
    let msg = &view.messages[0];
    assert_eq!(msg.text, "hello");
    assert!(msg.edited);
    assert_eq!(msg.reactions.get("🐶"), Some(&vec![alice.id]));

    // A member cannot delete others' messages; a mod can.
    let not_mine = w.post(&bob, ch, Body::Delete(Delete { target: m }), &[r1], &[ch]);
    assert_eq!(w.status(&not_mine), EntryStatus::Valid, "bob is an admin");
    let dave = w.identity(40, &[ch]);
    let d = w.add(&owner, &dave, &[dave.id]);
    let m2 = w.say(&carol, ch, "second", &[not_mine], &[d]);
    let dave_del = w.post(&dave, ch, Body::Delete(Delete { target: m2 }), &[m2], &[d]);
    assert_eq!(
        w.status(&dave_del),
        EntryStatus::Invalid(Invalid::NotAuthor)
    );
    let view = w.store.channel_view(&ch).unwrap();
    assert!(view.messages[0].deleted);
    assert_eq!(view.messages[0].text, "");
    assert!(!view.messages[1].deleted);
}

/// Regression for a `timestamps_never_change_authority` failure (minimal
/// case: alice and the owner each post concurrently, then the owner edits).
/// With the edit target fixed, every verdict is the same under any
/// timestamps: only the author may edit, and `ts` is never read for
/// validity. (The failure was in the test generator, which chose the edit
/// target by entry ID; IDs hash `ts`, so the two runs edited different
/// messages.)
#[test]
fn edit_verdicts_do_not_depend_on_timestamps() {
    let plans: [&[u64]; 4] = [
        &[], // the harness clock
        &[629_606_907_712, 1_265_535_375_320, 150_548_789],
        &[150_548_789, 1_265_535_375_320, 629_606_907_712],
        &[u64::MAX, 0, 1],
    ];
    for plan in plans {
        let (mut w, owner, alice, _bob, _carol, ch) = community();
        w.ts_plan = plan.to_vec();
        let by_alice = w.say(&alice, ch, "msg 0", &[], &[ch]);
        let by_owner = w.say(&owner, ch, "msg 1", &[], &[ch]);
        let edit = |w: &mut World, p: &Person, target| {
            w.post(
                p,
                ch,
                Body::Edit(Edit {
                    target,
                    text: "edit".into(),
                }),
                &[by_alice, by_owner],
                &[ch],
            )
        };
        let owner_own = edit(&mut w, &owner, by_owner);
        let owner_others = edit(&mut w, &owner, by_alice);
        let alice_own = edit(&mut w, &alice, by_alice);
        assert_eq!(w.status(&owner_own), EntryStatus::Valid, "plan {plan:?}");
        assert_eq!(
            w.status(&owner_others),
            EntryStatus::Invalid(Invalid::NotAuthor),
            "plan {plan:?}"
        );
        assert_eq!(w.status(&alice_own), EntryStatus::Valid, "plan {plan:?}");
    }
}

#[test]
fn threads_and_tasks() {
    let (mut w, _owner, alice, bob, carol, ch) = community();
    let root = w.say(&carol, ch, "we should ship spike 1", &[], &[ch]);
    let open = w.post(
        &carol,
        ch,
        Body::ThreadOpen(ThreadOpen {
            root,
            title: "spike 1".into(),
        }),
        &[root],
        &[ch],
    );
    assert_eq!(w.status(&open), EntryStatus::Valid);
    let t1 = w.post(
        &carol,
        open,
        Body::TaskSet(TaskSet {
            status: Some(TaskStatus::InProgress),
            assignee: Some(Some(alice.id)),
            due: Some(Some(T0 + 7 * 86_400_000)),
        }),
        &[],
        &[ch],
    );
    // Two concurrent status updates: the higher entry ID wins.
    let t2 = w.post(
        &alice,
        open,
        Body::TaskSet(TaskSet {
            status: Some(TaskStatus::Blocked),
            ..TaskSet::default()
        }),
        &[t1],
        &[ch],
    );
    let t3 = w.post(
        &bob,
        open,
        Body::TaskSet(TaskSet {
            status: Some(TaskStatus::Done),
            ..TaskSet::default()
        }),
        &[t1],
        &[ch],
    );
    let in_thread = w.say(&bob, open, "on it", &[t2, t3], &[ch]);
    assert_eq!(w.status(&in_thread), EntryStatus::Valid);
    let thread_view = w.store.channel_view(&open).unwrap();
    assert_eq!(
        thread_view.log,
        LogRef::Thread {
            thread: open,
            channel: ch
        }
    );
    let task = thread_view.task.unwrap();
    let want = if t2 > t3 {
        TaskStatus::Blocked
    } else {
        TaskStatus::Done
    };
    assert_eq!(task.status, want);
    assert_eq!(task.assignee, Some(alice.id));
    assert_eq!(thread_view.messages.len(), 1);
    // The channel lists the thread.
    let view = w.store.channel_view(&ch).unwrap();
    assert_eq!(view.threads.len(), 1);
    assert_eq!(view.threads[0].root, root);

    // A task field outside a thread, and an assignee who is not a member.
    let stray = w.post(&bob, ch, Body::TaskSet(TaskSet::default()), &[open], &[ch]);
    assert_eq!(w.status(&stray), EntryStatus::Invalid(Invalid::NotAThread));
    let outsider = w.identity(77, &[ch]);
    let bad = w.post(
        &bob,
        open,
        Body::TaskSet(TaskSet {
            assignee: Some(Some(outsider.id)),
            ..TaskSet::default()
        }),
        &[in_thread],
        &[outsider.id],
    );
    assert_eq!(
        w.status(&bad),
        EntryStatus::Invalid(Invalid::AssigneeNotMember)
    );
    // Clearing the assignee.
    let clear = w.post(
        &bob,
        open,
        Body::TaskSet(TaskSet {
            assignee: Some(None),
            ..TaskSet::default()
        }),
        &[bad],
        &[ch],
    );
    assert_eq!(w.status(&clear), EntryStatus::Valid);
    assert_eq!(
        w.store.channel_view(&open).unwrap().task.unwrap().assignee,
        None
    );
}

#[test]
fn thread_entries_need_a_valid_thread() {
    let (mut w, owner, alice, _bob, carol, ch) = community();
    let root = w.say(&carol, ch, "root", &[], &[ch]);
    // Carol opens a thread citing membership heads; then she is banned
    // with that ban in the thread entry's auth_heads.
    let open = w.post(
        &carol,
        ch,
        Body::ThreadOpen(ThreadOpen {
            root,
            title: "t".into(),
        }),
        &[root],
        &[ch],
    );
    let ban = w.ban(&alice, &carol, &[ch]);
    let reply = w.say(&owner, open, "noted", &[], &[ban]);
    // Spike 8: the ban is outside her entries' auth heads, so they wait
    // for a sequencer to say what came first.
    assert_eq!(w.status(&open), EntryStatus::Pending);
    assert_eq!(w.status(&reply), EntryStatus::Pending);
    // The owner sequences: it saw her thread before the ban.
    w.anchor(
        &owner,
        (&[ch], &[(ch, &[open])]),
        (&[ban], &[(ch, &[open])]),
    );
    assert_eq!(w.status(&open), EntryStatus::Valid);
    assert_eq!(w.status(&reply), EntryStatus::Valid);
    // A thread whose opener was not a member makes its entries invalid.
    let outsider = w.identity(77, &[ban]);
    let root2 = w.say(&owner, ch, "root2", &[open], &[outsider.id]);
    let bad_open = w.post(
        &outsider,
        ch,
        Body::ThreadOpen(ThreadOpen {
            root: root2,
            title: "x".into(),
        }),
        &[root2],
        &[outsider.id],
    );
    let in_bad = w.say(&owner, bad_open, "hm", &[], &[outsider.id]);
    assert!(matches!(w.status(&bad_open), EntryStatus::Invalid(_)));
    assert_eq!(
        w.status(&in_bad),
        EntryStatus::Invalid(Invalid::ThreadNotValid)
    );
}

/// However many loose ends others leave, a device cites its own last entry,
/// so what it writes is one line.
#[test]
fn a_device_always_cites_its_own_last_entry() {
    let (mut w, _, alice, bob, _, ch) = community();
    let root = w.say(&bob, ch, "hi", &[], &[ch]);
    let mine = w.say(&alice, ch, "mine", &[root], &[ch]);
    for n in 0..150 {
        w.say(&bob, ch, &format!("{n}"), &[root], &[ch]);
    }
    let theirs = w.store.cite(&ch, &bob.key.public(), None);
    assert!(!theirs.contains(&mine), "one of the oldest of 151 ends");
    for target in [None, Some(&root)] {
        let cited = w.store.cite(&ch, &alice.key.public(), target);
        assert_eq!(cited.len(), pooch_log::CITED);
        assert!(cited.contains(&mine));
    }
}

/// What nobody could have been allowed to write by what they knew, and what
/// came to be not allowed only later.
#[test]
fn never_allowed_goes_by_what_the_author_knew() {
    let (mut w, owner, alice, _, carol, ch) = community();
    let late = w.say(&carol, ch, "written before she heard", &[], &[ch]);
    // Alice, who is an admin, let Dave in, and he writes. The owner bans her
    // as if that had been before, so he never was a member.
    let dave = w.identity(40, &[ch]);
    let d = w.add(&alice, &dave, &[dave.id]);
    let his = w.say(&dave, ch, "hello", &[], &[d]);
    w.ban(&owner, &alice, &[ch]);
    let banned = w.ban(&owner, &carol, &[ch]);
    let after = w.say(&carol, ch, "still here", &[], &[banned]);
    let why = |id| w.store.never_allowed(w.store.get(id).unwrap());
    assert_eq!(why(&late), None);
    assert!(!w.status(&his).is_accepted(), "it doesn't count now");
    assert_eq!(why(&his), None, "but he couldn't know");
    assert_eq!(why(&after), Some(pooch_auth::ContentReason::NotAMember));
    let mut e = w.store.get(&late).unwrap().entry().clone();
    e.seq += 1000;
    let made_up = e.sign(&key(99));
    let why = w.store.never_allowed(&made_up);
    assert_eq!(why, Some(pooch_auth::ContentReason::DeviceNotValid));
}
