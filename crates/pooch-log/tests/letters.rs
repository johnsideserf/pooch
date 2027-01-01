//! Letters that are in no log: which of them count, and what a server that
//! works together with a thief can't do.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::*;
use pooch_crypto::SigningKey;
use pooch_log::{Letter, Standing, StatementAdded, StatementLimits};
use pooch_wire::body::*;
use pooch_wire::statement::{HeadsStatement, LogHeads};
use pooch_wire::{EntryId, Hash};

/// Carol has a phone, which gets stolen and then removed. There is a server.
struct Theft {
    w: World,
    owner: Person,
    server: Person,
    alice: Person,
    carol: Person,
    phone: Person,
    /// The head before the phone was removed, and its removal.
    before: EntryId,
    removed: EntryId,
}

const ROOT: Hash = Hash([0x55; 32]);

fn theft() -> Theft {
    let (mut w, owner, alice, _bob, carol, ch) = community();
    let server = w.identity(90, &[ch]);
    let joined = w.add(&owner, &server, &[server.id]);
    let servers = vec![server.id];
    let listed = w.mem(&owner, Body::ServerList(ServerList { servers }), &[joined]);
    let phone = carol.device(31);
    let before = w.add_device(&carol, &phone, &[listed]);
    let removed = w.remove_device(&carol, &phone, &[before]);
    Theft {
        w,
        owner,
        server,
        alice,
        carol,
        phone,
        before,
        removed,
    }
}

impl Theft {
    /// A statement by `by` with the membership head `head`.
    fn states(
        &mut self,
        by: &Person,
        seq: u64,
        prev: Option<&HeadsStatement>,
        step: Option<&HeadsStatement>,
        head: EntryId,
        mail: Hash,
    ) -> HeadsStatement {
        self.states_all(by, seq, prev, step, &[head], mail)
    }

    /// The same with several heads.
    fn states_all(
        &mut self,
        by: &Person,
        seq: u64,
        prev: Option<&HeadsStatement>,
        step: Option<&HeadsStatement>,
        heads: &[EntryId],
        mail: Hash,
    ) -> HeadsStatement {
        let c = self.w.community;
        let id = |s: Option<&HeadsStatement>| s.map(HeadsStatement::id);
        let logs = vec![LogHeads {
            log: c,
            heads: heads.to_vec(),
        }];
        let at = (seq, id(prev), id(step));
        let s = HeadsStatement::sign_with_mail(&by.key, c, by.id, at, mail, logs);
        let added = self.w.store.add_statement(s.clone());
        assert!(matches!(added, StatementAdded::Kept | StatementAdded::Held));
        s
    }

    /// Where a letter from the phone stands, from before the removal by its
    /// own account.
    fn phones(&self, had: EntryId, root: Option<Hash>) -> Standing {
        self.w.store.letter_standing(&Letter {
            author: &self.carol.id,
            device: &self.phone.key.public(),
            heads: &[self.before],
            had: &[had],
            root: root.as_ref(),
        })
    }
}

fn other(n: u8) -> Hash {
    Hash([n; 32])
}

fn dup(p: &Person) -> Person {
    Person {
        key: p.key.duplicate(),
        id: p.id,
    }
}

#[test]
fn if_nothing_changed_the_servers_word_isnt_asked_for() {
    let t = theft();
    let l = Letter {
        author: &t.carol.id,
        device: &t.carol.key.public(),
        heads: &[t.before],
        had: &[t.removed],
        root: None,
    };
    assert_eq!(t.w.store.letter_standing(&l), Standing::Counts);
    // One that knew of the removal is refused by its own heads.
    let late = Letter {
        device: &t.phone.key.public(),
        heads: &[t.removed],
        root: Some(&ROOT),
        ..l
    };
    assert_eq!(t.w.store.letter_standing(&late), Standing::Refused);
    let unknown = Letter {
        heads: &[other(1)],
        ..l
    };
    assert_eq!(t.w.store.letter_standing(&unknown), Standing::Waits);
}

/// Dave writes right after he was let in. Then somebody bans whoever let
/// him in, as if from before, and is put out for that. In between Dave's
/// letter doesn't count. That isn't final, and must not look so.
#[test]
fn a_letter_can_count_again() {
    let (mut w, owner, alice, bob, _carol, ch) = community();
    let start = ch;
    let dave = w.identity(91, &[start]);
    let joined = w.add(&alice, &dave, &[dave.id]);
    let standing = |w: &World, key: &SigningKey| {
        w.store.letter_standing(&Letter {
            author: &dave.id,
            device: &key.public(),
            heads: &[joined],
            had: &[joined],
            root: None,
        })
    };
    assert_eq!(standing(&w, &dave.key), Standing::Counts);
    w.ban(&bob, &alice, &[start]);
    assert_eq!(standing(&w, &dave.key), Standing::Refused);
    w.ban(&owner, &bob, &[start]);
    assert_eq!(standing(&w, &dave.key), Standing::Counts);
    // One that is signed with some other key never will.
    assert_eq!(standing(&w, &key(200)), Standing::Never);
}

/// This device lost a part of the membership log, and is getting it back. It
/// doesn't know any more what it had when a letter came, so it waits, and
/// doesn't take a letter of a removed device for an old one.
#[test]
fn what_was_here_once_and_is_gone_leaves_a_letter_waiting() {
    let t = theft();
    assert_eq!(t.phones(t.removed, None), Standing::Refused);
    assert_eq!(t.phones(other(77), None), Standing::Waits);
}

#[test]
fn what_waited_before_the_removal_counts_and_nothing_else() {
    let mut t = theft();
    let server = dup(&t.server);
    assert_eq!(t.phones(t.before, None), Standing::Counts, "had it before");
    assert_eq!(t.phones(t.removed, None), Standing::Refused);
    let first = t.before;
    // The server hasn't said yet when it had the removal.
    assert_eq!(t.phones(t.removed, Some(ROOT)), Standing::Waits);
    let s1 = t.states(&server, 1, None, None, first, other(1));
    assert_eq!(t.phones(t.removed, Some(ROOT)), Standing::Waits);
    let gone = t.removed;
    let s2 = t.states(&server, 2, Some(&s1), Some(&s1), gone, ROOT);
    assert_eq!(t.phones(t.removed, Some(ROOT)), Standing::Counts);
    // It waited at an earlier change of the log.
    assert_eq!(t.phones(t.removed, Some(other(1))), Standing::Counts);
    // And one that came afterwards is in a later tree.
    let later = t.w.identity(40, &[gone]).id;
    t.states(&server, 3, Some(&s2), Some(&s2), later, other(3));
    assert_eq!(t.phones(t.removed, Some(other(3))), Standing::Refused);
    assert_eq!(t.phones(t.removed, Some(other(9))), Standing::Refused);
}

/// Two statements with one number prove that the server lies.
#[test]
fn a_second_line_makes_the_server_count_for_nothing() {
    let mut t = theft();
    let server = dup(&t.server);
    let (first, gone) = (t.before, t.removed);
    let s1 = t.states(&server, 1, None, None, first, other(1));
    t.states(&server, 2, Some(&s1), Some(&s1), gone, other(2));
    t.states(&server, 2, Some(&s1), Some(&s1), gone, ROOT);
    assert_eq!(t.w.store.statement_forks().len(), 1);
    for root in [ROOT, other(1), other(2)] {
        assert_eq!(t.phones(gone, Some(root)), Standing::Waits);
    }
    assert_eq!(t.phones(gone, None), Standing::Refused);
}

/// An admin's app signs statements too when it has no connection. It has no
/// mailbox, whatever it says.
#[test]
fn only_a_server_can_say_that_something_waited() {
    let mut t = theft();
    let alice = dup(&t.alice);
    let (first, gone) = (t.before, t.removed);
    let a1 = t.states(&alice, 1, None, None, first, other(1));
    t.states(&alice, 2, Some(&a1), Some(&a1), gone, ROOT);
    assert_eq!(t.phones(gone, Some(ROOT)), Standing::Waits);
}

/// The letter waited when somebody else's device was removed. Many people
/// joined since, in a community with very long lists, and then the phone was
/// removed. Statements in between are let go of. If each led to the one
/// before it, the line would be broken.
#[test]
#[ignore = "hashes two gigabytes; run it in a release build"]
fn a_long_line_doesnt_break() {
    for by_the_rule in [true, false] {
        let mut t = theft();
        let (server, alice) = (dup(&t.server), dup(&t.alice));
        let (c, tablet) = (t.w.community, alice.device(33));
        let has = t.w.add_device(&alice, &tablet, &[t.before]);
        let first_removal = t.w.remove_device(&alice, &tablet, &[has]);
        let mut heads = vec![vec![has], vec![first_removal]];
        let mut on = first_removal;
        for n in 0..45 {
            on = t.w.identity(100 + n, &[on]).id;
            heads.push(vec![on]);
        }
        heads.push(vec![on, t.removed]);
        let thread = Hash([1; 32]);
        let long: Vec<Hash> = (0..800_000_u32)
            .map(|n| {
                let mut b = [2; 32];
                b[1..5].copy_from_slice(&n.to_be_bytes());
                Hash(b)
            })
            .collect();
        let mut last: Option<HeadsStatement> = None;
        let empty = t.w.store.clone();
        for (n, heads) in heads.into_iter().enumerate() {
            let logs = vec![
                LogHeads { log: c, heads },
                LogHeads {
                    log: thread,
                    heads: long.clone(),
                },
            ];
            let prev = last.as_ref().map(HeadsStatement::id);
            let step = last.as_ref().and_then(|l| t.w.store.step_after(l));
            let step = if by_the_rule { step } else { prev };
            let mail = if n == 1 { ROOT } else { other(9) };
            let at = (n as u64 + 1, prev, step);
            let s = HeadsStatement::sign_with_mail(&server.key, c, server.id, at, mail, logs);
            t.w.store.add_statement(s.clone());
            last = Some(s);
        }
        assert!(t.w.store.statements().count() < 45, "some are gone");
        assert!(t.w.store.statement_forks().is_empty());
        // Whoever starts anew, or syncs, has only what is kept for good.
        let kept: Vec<HeadsStatement> = t.w.store.statements().cloned().collect();
        t.w.store = empty;
        for s in kept {
            t.w.store.add_statement(s);
        }
        let stands = t.phones(t.removed, Some(ROOT));
        if by_the_rule {
            assert_eq!(stands, Standing::Counts);
        } else {
            assert_eq!(stands, Standing::Waits, "this test tests nothing");
        }
    }
}

/// The server goes on as a new device, and that one says when it had the
/// phone's removal. The letter waited at an earlier one, which the old
/// device had stated.
#[test]
fn a_line_goes_on_across_devices() {
    let mut t = theft();
    let (server, owner) = (dup(&t.server), dup(&t.owner));
    let new = server.device(91);
    let tablet = owner.device(77);
    let has = t.w.add_device(&owner, &tablet, &[t.before]);
    let earlier = t.w.remove_device(&owner, &tablet, &[has]);
    let added = t.w.add_device(&server, &new, &[earlier]);
    let s1 = t.states(&server, 1, None, None, has, other(1));
    let s2 = t.states(&server, 2, Some(&s1), None, earlier, ROOT);
    let b1 = t.states(&new, 1, Some(&s2), Some(&s2), added, other(3));
    let both = [added, t.removed];
    t.states_all(&new, 2, Some(&b1), Some(&s2), &both, other(4));
    assert_eq!(t.phones(t.removed, Some(ROOT)), Standing::Counts);
    assert_eq!(t.phones(t.removed, Some(other(9))), Standing::Refused);
}

/// What is in between may arrive later. Until then nothing is decided.
#[test]
fn a_gap_in_the_line_is_waited_for() {
    let mut t = theft();
    let server = dup(&t.server);
    let (first, gone) = (t.before, t.removed);
    let w = &mut t.w;
    let mid = w.identity(40, &[first]).id;
    let c = w.community;
    let logs = |heads: Vec<EntryId>| vec![LogHeads { log: c, heads }];
    let sign = |at, mail, heads| {
        HeadsStatement::sign_with_mail(&server.key, c, server.id, at, mail, logs(heads))
    };
    let s1 = sign((1, None, None), ROOT, vec![first]);
    let s2 = sign((2, Some(s1.id()), Some(s1.id())), other(2), vec![mid]);
    let s3 = sign((3, Some(s2.id()), Some(s2.id())), other(3), vec![mid, gone]);
    for (s, then) in [
        (&s3, Standing::Waits),
        (&s2, Standing::Waits),
        (&s1, Standing::Counts),
    ] {
        t.w.store.add_statement(s.clone());
        assert_eq!(t.phones(gone, Some(ROOT)), then);
    }
}

/// A ban that is taken back changes nothing, and neither does one that
/// turns out never to have counted.
#[test]
fn a_judgement_is_the_same_whenever_it_is_asked_for() {
    let (mut w, owner, alice, _bob, carol, ch) = community();
    let ban = w.ban(&alice, &carol, &[ch]);
    let key = carol.key.public();
    let of = |w: &World, had: EntryId| {
        w.store.letter_standing(&Letter {
            author: &carol.id,
            device: &key,
            heads: &[ch],
            had: &[had],
            root: None,
        })
    };
    assert_eq!(of(&w, ban), Standing::Refused);
    let mut taken_back = w.store.clone();
    // Taking a ban back makes nobody a member; being let in again does.
    let unban = w.unban(&alice, &carol, &[ban]);
    assert_eq!(of(&w, unban), Standing::Refused);
    let back = w.add(&alice, &carol, &[unban]);
    assert_eq!(of(&w, back), Standing::Counts);
    // On another device: the owner had put Alice out at the same time.
    std::mem::swap(&mut w.store, &mut taken_back);
    w.ban(&owner, &alice, &[ch]);
    assert_eq!(of(&w, ban), Standing::Counts);
}

/// The server's statement on the removal was too long to be kept here. It
/// said something, and nobody knows what: the letter waits. It isn't refused
/// for what is missing here, and no later word takes the place of that one.
#[test]
fn a_word_that_couldnt_be_kept_leaves_a_letter_waiting() {
    let mut t = theft();
    let server = dup(&t.server);
    let (first, gone) = (t.before, t.removed);
    t.w.store.limit_statements(StatementLimits {
        longest: 2_000,
        ..StatementLimits::default()
    });
    let s1 = t.states(&server, 1, None, None, first, other(1));
    let logs = (0..60).map(|n| LogHeads {
        log: if n == 0 {
            t.w.community
        } else {
            other(100 + n)
        },
        heads: vec![if n == 0 { gone } else { other(n) }],
    });
    let (c, at) = (t.w.community, (2, Some(s1.id()), None));
    let long = HeadsStatement::sign_with_mail(&server.key, c, server.id, at, ROOT, logs.collect());
    t.w.store.add_statement(long);
    assert_eq!(t.phones(gone, Some(ROOT)), Standing::Waits);
    assert_eq!(t.phones(gone, Some(other(9))), Standing::Waits);
    // What needs no word isn't held up.
    assert_eq!(t.phones(first, None), Standing::Counts);
}

/// The one before the last statement had to go. What that one says about
/// its `step` still leads past it to the last removal, and the next one
/// names it.
#[test]
fn a_step_is_found_without_the_statement_before() {
    let mut t = theft();
    let (server, owner) = (dup(&t.server), dup(&t.owner));
    let tablet = owner.device(77);
    let has = t.w.add_device(&owner, &tablet, &[t.removed]);
    let later = t.w.remove_device(&owner, &tablet, &[has]);
    let s1 = t.states(&server, 1, None, None, t.removed, other(1));
    let c = t.w.community;
    let list = |head| {
        vec![LogHeads {
            log: c,
            heads: vec![head],
        }]
    };
    let at = (2, Some(s1.id()), Some(s1.id()));
    let s2 = HeadsStatement::sign_with_mail(&server.key, c, server.id, at, other(2), list(has));
    // (It never comes here, as if it had been let go of.)
    let s3 = t.states(&server, 3, Some(&s2), Some(&s1), later, ROOT);
    assert_eq!(t.w.store.step_after(&s3), Some(s3.id()));
    t.w.store.add_statement(s2);
    assert_eq!(t.w.store.step_after(&s3), Some(s3.id()));
}
