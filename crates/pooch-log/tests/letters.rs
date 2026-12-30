//! Letters that are in no log: which of them count, and what a server that
//! works together with a thief can't do.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::*;
use pooch_log::{Letter, Standing, StatementAdded};
use pooch_wire::body::*;
use pooch_wire::statement::{HeadsStatement, LogHeads};
use pooch_wire::{EntryId, Hash};

/// Carol has a phone, which gets stolen and then removed. There is a server.
struct Theft {
    w: World,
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
        let c = self.w.community;
        let id = |s: Option<&HeadsStatement>| s.map(HeadsStatement::id);
        let logs = vec![LogHeads {
            log: c,
            heads: vec![head],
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

/// The server left a number free, and signs a statement as if from before
/// the removal once the thief has written something.
#[test]
fn a_statement_slipped_in_later_counts_for_nothing() {
    let mut t = theft();
    let server = dup(&t.server);
    let (first, gone) = (t.before, t.removed);
    let s1 = t.states(&server, 1, None, None, first, other(1));
    let s9 = t.states(&server, 9, Some(&s1), Some(&s1), gone, other(9));
    let forged = t.states(&server, 5, Some(&s1), Some(&s1), first, ROOT);
    assert_eq!(t.phones(gone, Some(ROOT)), Standing::Refused);
    // Nor if a later one leads back to it.
    let later = t.w.identity(40, &[gone]).id;
    t.states(&server, 10, Some(&s9), Some(&forged), later, other(10));
    assert_eq!(t.phones(gone, Some(ROOT)), Standing::Refused);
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
