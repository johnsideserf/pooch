//! What may show in a conversation, what was told, devices that have used up
//! their points, and proofs that stay.

use super::desk::Desk;
use super::findings::{a_desk, were, who};
use super::format::give;
use super::screens::{events, view};
use super::*;
use crate::host::HostEvent;
use pooch_wire::codec::Enc;

/// A letter of version 2, as far as this one can read it.
fn later(c: &MemCommunity, by: (&str, &SigningKey), people: &[IdentityId], n: u64) -> Vec<u8> {
    let (author, sign) = (c.identity(by.0).unwrap(), by.1);
    let community = c.host.store().community();
    let mut people = people.to_vec();
    people.sort_unstable();
    let start = (people.len() > 2).then_some(letter::Start {
        random: [1; 16],
        from: None,
    });
    let mut e = Enc::new();
    e.array(12).str("pooch private letter").u64(2);
    e.hash(&community).hash(&author).key(&sign.public());
    let talk = conversation(&community, &people, start.as_ref());
    e.hash(&talk).opt(&start, |e, s| s.write(e));
    e.hash_set(&people).u64(n).str("who").str("knows");
    let fields = e.into_bytes();
    let sig = sign.sign(&fields).0;
    let mut e = Enc::new();
    e.array(3).bytes(&fields).bytes(&sig);
    e.opt(&None::<u8>, |_, _| {});
    e.into_bytes()
}

/// Carl hands `bytes` over for one of `to`'s devices.
fn carl_brings(c: &mut MemCommunity, to: &str, bytes: &[u8]) {
    let to = device(c, to);
    hand_over(c, "carl", to, seal_bytes(c, "carl", bytes, &to));
    steps(c, 60);
}

/// A conversation that only a later version can have shows, but nothing can
/// be written there: nobody could read it, the writer after a restart
/// neither.
#[test]
fn nothing_is_written_where_nobody_could_read_it() {
    let (_d, mut c) = pack(700);
    let crowd = (40..50).map(|n| Hash([n; 32]));
    let both = ["alice", "bob"].map(|p| c.identity(p).unwrap());
    let all: Vec<IdentityId> = crowd.chain(both).collect();
    let bytes = later(&c, ("alice", &key(&c, "alice")), &all, 1);
    carl_brings(&mut c, "bob", &bytes);
    let core = &mut c.node("bob").unwrap().core;
    let talk = core.private_talks()[0].id;
    assert!(core.private_can_write(&talk).is_err());
    let no = core.private_write(&talk, kinds::message("hello?"));
    let why = no.unwrap_err().to_string();
    assert!(why.contains("newer version"), "{why}");
}

/// Somebody took Bob's old phone and signs a letter that this version can't
/// judge. It is kept for one that can, and shows nowhere until then.
#[test]
fn a_removed_device_gets_no_line_into_a_conversation() {
    let (_d, mut c) = pack(701);
    say(&mut c, "bob", "alice", "one");
    steps(&mut c, 60);
    let (phone, old) = (device(&c, "bob2"), key(&c, "bob2"));
    let both = ["alice", "bob"].map(|p| c.identity(p).unwrap());
    let core = &mut c.node("bob").unwrap().core;
    core.remove_device(&phone, OnPurpose::default()).unwrap();
    steps(&mut c, 200);
    events(&mut c, "alice");
    for n in [1, 9000] {
        let bytes = later(&c, ("bob", &old), &both, n);
        carl_brings(&mut c, "alice", &bytes);
    }
    let told = events(&mut c, "alice");
    let private = |e: &CoreEvent| matches!(e, CoreEvent::Private { .. });
    assert!(!told.iter().any(private), "{told:?}");
    for restart in [false, true] {
        if restart {
            c.restart("alice").unwrap();
        }
        assert_eq!(texts(&c, "alice", "bob"), ["one"]);
        assert_eq!(view(&c, "alice", "bob").missing, 0);
        assert_eq!(c.nodes["alice"].core.private_unreadable().newer, 2);
    }
}

/// "Delete here only" works for what needs a newer version too, and it
/// doesn't come back. Its author can take it back.
#[test]
fn a_letter_of_a_later_version_can_be_deleted() {
    for by_author in [false, true] {
        let (_d, mut c) = pack(702);
        say(&mut c, "alice", "bob", "one");
        steps(&mut c, 60);
        let both = ["alice", "bob"].map(|p| c.identity(p).unwrap());
        let bytes = later(&c, ("alice", &key(&c, "alice")), &both, 2);
        carl_brings(&mut c, "bob", &bytes);
        let id = letters(&c, "bob", "alice")[1];
        if by_author {
            let mut l = letter(&c, "alice", ["alice", "bob"], "");
            (l.n, l.ts) = (3, crate::entries::now_ms());
            l.content = Content::Delete { target: id };
            give(&c, "alice", l, "bob");
            steps(&mut c, 60);
        } else {
            let core = &mut c.node("bob").unwrap().core;
            assert_eq!(core.private_would_forget(&id), Forgotten::OnlyHere);
            assert_eq!(core.private_forget(&id).unwrap(), Forgotten::OnlyHere);
        }
        assert_eq!(texts(&c, "bob", "alice"), ["one"], "{by_author}");
        // Whoever has it hands it over again.
        carl_brings(&mut c, "bob", &bytes);
        for restart in [false, true] {
            if restart {
                c.restart("bob").unwrap();
            }
            assert_eq!(texts(&c, "bob", "alice"), ["one"], "{by_author}");
            assert_eq!(view(&c, "bob", "alice").missing, 0, "{by_author}");
            let r = c.nodes["bob"].core.private_unreadable();
            assert_eq!(r, Unreadable::default());
        }
        assert!(!has(&kept(&c, "bob"), b"knows"), "its bytes are gone");
    }
}

/// The same if the deletion comes first.
#[test]
fn a_letter_of_a_later_version_that_was_taken_back_before_it_came() {
    let (_d, mut c) = pack(712);
    say(&mut c, "alice", "bob", "one");
    steps(&mut c, 60);
    let both = ["alice", "bob"].map(|p| c.identity(p).unwrap());
    let bytes = later(&c, ("alice", &key(&c, "alice")), &both, 2);
    // (Her other device has it, and so its ID is known.)
    carl_brings(&mut c, "alice2", &bytes);
    let id = letters(&c, "alice2", "bob")[1];
    let mut l = letter(&c, "alice", ["alice", "bob"], "");
    (l.n, l.ts) = (3, crate::entries::now_ms());
    l.content = Content::Delete { target: id };
    give(&c, "alice", l, "bob");
    steps(&mut c, 60);
    carl_brings(&mut c, "bob", &bytes);
    for restart in [false, true] {
        if restart {
            c.restart("bob").unwrap();
        }
        assert_eq!(texts(&c, "bob", "alice"), ["one"], "{restart}");
        assert_eq!(view(&c, "bob", "alice").missing, 0, "{restart}");
    }
    assert!(!has(&kept(&c, "bob"), b"knows"), "its bytes are gone");
}

/// What was missing when you were told comes after all. Something else that
/// is lost later is said.
#[test]
fn a_later_loss_is_said_after_an_earlier_one_was_noticed() {
    let (_d, mut c) = pack(703);
    let write = |c: &mut MemCommunity, all: &[u64]| {
        for n in all {
            let mut l = letter(c, "alice", ["alice", "bob"], &format!("{n}"));
            (l.n, l.ts) = (*n, *n);
            give(c, "alice", l, "bob");
        }
        steps(c, 60);
    };
    write(&mut c, &[1, 4]);
    let alice = c.identity("alice").unwrap();
    assert_eq!(view(&c, "bob", "alice").missing, 2);
    let core = &mut c.node("bob").unwrap().core;
    let talk = core.private_with(&alice);
    core.private_noticed(Some(&talk)).unwrap();
    assert_eq!(view(&c, "bob", "alice").missing, 0);
    // All at once: one of the two that were missing, and a gap behind it.
    write(&mut c, &[2, 6]);
    assert_eq!(view(&c, "bob", "alice").missing, 1);
    c.restart("bob").unwrap();
    assert_eq!(view(&c, "bob", "alice").missing, 1);
    write(&mut c, &[3, 5]);
    assert_eq!(view(&c, "bob", "alice").missing, 0);
    write(&mut c, &[9]);
    assert_eq!(view(&c, "bob", "alice").missing, 2);
}

/// Everybody else has left. What you wrote can still be taken back from
/// your own devices.
#[test]
fn alone_you_can_still_take_something_back() {
    let (_d, mut c) = pack(704);
    say(&mut c, "alice", "bob", "a secret");
    steps(&mut c, 100);
    assert_eq!(texts(&c, "alice2", "bob"), ["a secret"]);
    let bob = c.identity("bob").unwrap();
    let core = &mut c.node("owner").unwrap().core;
    core.ban_member(bob, BanWith::default()).unwrap();
    steps(&mut c, 300);
    let target = letters(&c, "alice", "bob")[0];
    let core = &mut c.node("alice").unwrap().core;
    let talk = core.private_with(&bob);
    assert!(core.private_write(&talk, kinds::message("hi")).is_err());
    let back = Content::Delete { target };
    core.private_write(&talk, back).unwrap();
    c.run_until(3000, |c| c.nodes["alice"].core.private_all_done())
        .unwrap();
    for who in ["alice", "alice2"] {
        assert_eq!(texts(&c, who, "bob"), ["Deleted"], "{who}");
        assert!(!has(&kept(&c, who), b"a secret"), "{who}");
        let v = view(&c, who, "bob");
        assert!(v.messages[0].change.is_none() && v.missing == 0);
    }
}

fn give_piece(d: &mut Desk, from: PublicKey, to: PublicKey, n: u32, size: usize) -> EnvelopeId {
    let mut envelope = vec![7; size];
    envelope[..4].copy_from_slice(&n.to_be_bytes());
    envelope[4..36].copy_from_slice(&to.0);
    let id = hash_blake3(&envelope);
    d.handle(who(from), MailMsg::Drop { to, envelope }).unwrap();
    d.drain().unwrap();
    id
}

/// Who has handed over as much as they may can still say what they got. If
/// not, it is sent again and again, and they pay for that.
#[test]
fn who_has_used_up_their_points_still_confirms() {
    let dir = tempfile::tempdir().unwrap();
    let [bob, bob2, carl] = [2, 18, 3].map(|n| PublicKey([n; 32]));
    let mut d = a_desk(dir.path(), &[bob, bob2, carl]);
    d.handle(who(bob), MailMsg::Collect).unwrap();
    let one = give_piece(&mut d, carl, bob, 1, SIZES[0]);
    let copy = give_piece(&mut d, bob2, bob, 2, SIZES[0]);
    d.limits.points = 20;
    for n in 10..60 {
        give_piece(&mut d, bob, carl, n, SIZES[0]);
    }
    for id in [one, copy] {
        d.handle(who(bob), MailMsg::Got { ids: vec![id] }).unwrap();
    }
    assert_eq!(d.shelf().waits(&bob).count(), 0);
    d.handle(who(bob2), MailMsg::Collect).unwrap();
    let told = d.drain().unwrap();
    let fetched = |(_, m): &(_, MailMsg)| matches!(m, MailMsg::Fetched { ids } if ids == &[copy]);
    assert!(told.iter().any(fetched), "{told:?}");
}

/// What was never sent to somebody isn't looked for when they say that they
/// got it, and so it stays. Made-up IDs cost nothing that way.
#[test]
fn what_wasnt_sent_isnt_taken_as_got() {
    let dir = tempfile::tempdir().unwrap();
    let [bob, bob2] = [2, 18].map(|n| PublicKey([n; 32]));
    let mut d = a_desk(dir.path(), &[bob, bob2]);
    let copy = give_piece(&mut d, bob2, bob, 2, SIZES[0]);
    d.handle(who(bob), MailMsg::Got { ids: vec![copy] })
        .unwrap();
    d.handle(who(bob2), MailMsg::Collect).unwrap();
    let told = d.drain().unwrap();
    let fetched = |(_, m): &(_, MailMsg)| matches!(m, MailMsg::Fetched { ids } if !ids.is_empty());
    assert!(!told.iter().any(fetched), "{told:?}");
}

/// Flips a byte of the slot with a header that `is` says it is, `at` bytes
/// into it.
fn spoil_slot(dir: &Path, at: usize, is: impl Fn(&[u8]) -> bool) {
    let (n, _) = slots_any(dir).into_iter().find(|(_, h)| is(h)).unwrap();
    let path = dir.join(shelf::FILE);
    let mut b = std::fs::read(&path).unwrap();
    b[shelf::BASE + n * shelf::SLOT + at] ^= 1;
    std::fs::write(&path, &b).unwrap();
}

/// Every slot in use, whatever is in it.
fn slots_any(dir: &Path) -> Vec<(usize, Vec<u8>)> {
    let b = std::fs::read(dir.join(shelf::FILE)).unwrap();
    let all = b[shelf::BASE..].chunks(shelf::SLOT).enumerate();
    let used = all.filter(|(_, s)| s[0] != 0);
    used.map(|(n, s)| (n, s[..shelf::HEAD].to_vec())).collect()
}

/// What the server notes about itself is damaged, after Bob's phone was
/// removed. What the phone wrote before that still has its proof.
#[test]
fn a_damaged_note_loses_no_proof() {
    let (_d, mut c) = pack(705);
    c.go_offline("alice").unwrap();
    c.go_offline("alice2").unwrap();
    say(&mut c, "bob2", "alice", "from the phone");
    steps(&mut c, 60);
    let phone = device(&c, "bob2");
    let core = &mut c.node("bob").unwrap().core;
    core.remove_device(&phone, OnPurpose::default()).unwrap();
    steps(&mut c, 200);
    c.host.release_lock();
    spoil_slot(&c.host_dir, shelf::HEAD + 3, |h| h[0] == 2);
    c.restart_host().unwrap();
    steps(&mut c, 200);
    let told: Vec<_> = std::iter::from_fn(|| c.host.next_event()).collect();
    let damaged = |e: &HostEvent| matches!(e, HostEvent::MailDamaged { .. });
    assert!(told.iter().any(damaged), "{told:?}");
    c.come_back("alice").unwrap();
    steps(&mut c, 300);
    assert_eq!(texts(&c, "alice", "bob"), ["from the phone"]);
}

/// The disk is full for a moment while the proofs are written down.
#[test]
fn a_disk_that_is_full_during_a_removal_loses_no_proof() {
    let dir = tempfile::tempdir().unwrap();
    let [bob, phone, alice] = [2, 18, 1].map(|n| PublicKey([n; 32]));
    let mut d = a_desk(dir.path(), &[bob, phone, alice]);
    let all = [1, 2, 3].map(|n| give_piece(&mut d, phone, alice, n, SIZES[0]));
    d.shelf().disk_full = true;
    were(
        &mut d,
        &[Hash([8; 32])],
        &[bob, phone, alice],
        &[bob, alice],
    );
    for _ in 0..50 {
        d.tick(1).unwrap();
    }
    assert!(d.is_building(), "it waits");
    d.shelf().disk_full = false;
    d.tick(1).unwrap();
    assert!(!d.is_building());
    let root = d.root().unwrap();
    drop(d);
    let mut d = Desk::open(dir.path()).unwrap();
    assert_eq!(d.root(), Some(root), "it is on the disk");
    for id in all {
        let (_, way) = d.shelf().get(&alice, &id).unwrap().unwrap();
        assert_eq!(way.map(|w| w.root(&id)), Some(root));
    }
    // If it stays full, it goes on all the same after a few seconds.
    d.root_is_stated().unwrap();
    d.all_is_stated();
    give_piece(&mut d, bob, alice, 2, SIZES[0]);
    d.shelf().disk_full = true;
    were(&mut d, &[Hash([7; 32])], &[bob, alice], &[alice]);
    for _ in 0..400 {
        d.tick(1).unwrap();
    }
    assert!(!d.is_building());
}

/// The ways are written, and then the flush with the root fails: it isn't
/// stated before it is on the disk.
#[test]
fn a_root_isnt_stated_before_it_is_on_the_disk() {
    let dir = tempfile::tempdir().unwrap();
    let [bob, phone, alice] = [2, 18, 1].map(|n| PublicKey([n; 32]));
    let mut d = a_desk(dir.path(), &[bob, phone, alice]);
    give_piece(&mut d, phone, alice, 1, SIZES[0]);
    d.shelf().sync_fails = true;
    were(
        &mut d,
        &[Hash([8; 32])],
        &[bob, phone, alice],
        &[bob, alice],
    );
    assert!(!d.shelf().sync_fails, "it was tried");
    assert!(d.is_building(), "it waits");
    d.tick(1).unwrap();
    assert!(!d.is_building());
    let root = d.root().unwrap();
    drop(d);
    assert_eq!(Desk::open(dir.path()).unwrap().root(), Some(root));
}

/// A long letter, one of its pieces damaged: it is lost, and that is said.
#[test]
fn a_long_letter_with_a_damaged_piece_is_counted() {
    for at in [10, shelf::HEAD + 10] {
        let dir = tempfile::tempdir().unwrap();
        let [bob, carl] = [2, 3].map(|n| PublicKey([n; 32]));
        let mut d = a_desk(dir.path(), &[bob, carl]);
        give_piece(&mut d, carl, bob, 1, SIZES[1]);
        give_piece(&mut d, carl, bob, 2, SIZES[0]);
        drop(d);
        spoil_slot(dir.path(), at, |h| h[0] == 1 && h[2] > 1);
        let mut d = Desk::open(dir.path()).unwrap();
        assert_eq!(d.shelf().waits(&bob).count(), 1);
        assert_eq!(d.shelf().missed(&bob).map(|m| m.1), Some(1), "{at}");
    }
}

/// One device alone that hands over all it may has a name too. Not while
/// everybody hands over again what was lost with a damaged file.
#[test]
fn a_flood_from_one_device_has_a_name() {
    for (damaged, older) in [(false, false), (true, false), (false, true)] {
        let dir = tempfile::tempdir().unwrap();
        if damaged {
            std::fs::write(dir.path().join(shelf::FILE), b"whatever").unwrap();
        }
        let [bob, carl] = [2, 3].map(|n| PublicKey([n; 32]));
        let mut d = a_desk(dir.path(), &[bob, carl]);
        if older {
            // It is from before it gave this receipt.
            let receipts = vec![[7; 64]];
            d.handle(who(bob), MailMsg::Check { receipts }).unwrap();
            d.drain().unwrap();
        }
        let damaged = damaged || older;
        d.limits.points = 20;
        for n in 0..15 {
            give_piece(&mut d, carl, bob, n, SIZES[0]);
        }
        let named: Vec<IdentityId> = d.take_floods().into_iter().collect();
        let carl = if damaged {
            vec![]
        } else {
            vec![who(carl).identity]
        };
        assert_eq!(named, carl);
    }
}

/// The root is in a statement, and the disk is full when that is noted. The
/// server starts again, and something else is new: no second one carries it.
#[test]
fn no_root_stands_in_two_statements_after_a_start() {
    let (_d, mut c) = pack(706);
    c.link_device("carl2", "carl").unwrap();
    c.settle(20_000).unwrap();
    c.go_offline("bob").unwrap();
    say(&mut c, "alice", "bob", "psst");
    steps(&mut c, 60);
    let old = device(&c, "carl2");
    let core = &mut c.node("carl").unwrap().core;
    core.remove_device(&old, OnPurpose::default()).unwrap();
    c.host.mail_root_stays();
    let last = |c: &MemCommunity| c.host.node().last_statement().cloned().unwrap();
    let mut stated: BTreeMap<Hash, u64> = BTreeMap::new();
    for _ in 0..200 {
        c.step().unwrap();
        stated.insert(last(&c).mail, last(&c).seq);
    }
    let copy = tempfile::tempdir().unwrap();
    std::fs::copy(c.host_dir.join(shelf::FILE), copy.path().join(shelf::FILE)).unwrap();
    let real = Desk::open(copy.path()).unwrap().root().unwrap();
    let first = stated[&real];
    c.restart_host().unwrap();
    let core = &mut c.node("carl").unwrap().core;
    core.set_profile("Carl again", None).unwrap();
    for _ in 0..300 {
        c.step().unwrap();
        let s = last(&c);
        assert!(s.seq <= first || s.mail != real, "{} and {first}", s.seq);
    }
    assert!(last(&c).seq > first, "there was something new");
}
