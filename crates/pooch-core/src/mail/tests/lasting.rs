//! What must hold over a long time and with somebody who means harm: no
//! junk that stays or is looked at again and again, nobody who uses up the
//! room of others, and nothing that is deleted for others by mistake.

use pooch_wire::body::Body;
use pooch_wire::codec::Enc;

use super::format::give;
use super::kinds::{group, message, odd, shown};
use super::letter::Stated;
use super::*;

const NONE: MailLimits = MailLimits {
    points: 10_000,
    slots: 0,
    each: 0,
    all_slots: 1_000_000,
    each_of_all: 10_000,
    drawn: false,
    copies: 4 << 20,
    all_copies: 64 << 20,
};

/// Hands `envelope` to `to` as if the server did.
fn bring(c: &MemCommunity, to: &str, envelope: Vec<u8>) {
    bring_with(c, to, envelope, None);
}

fn bring_with(c: &MemCommunity, to: &str, envelope: Vec<u8>, way: Option<pooch_wire::posted::Way>) {
    let id = hash_blake3(&envelope);
    let m = MailMsg::Mail { id, way, envelope };
    let server = c.nodes[to].core.server_peer();
    c.net.inject_raw(server, peer(c, to), m.to_frame()).unwrap();
}

fn ahead() -> u64 {
    crate::entries::now_ms() + 400 * 86_400_000
}

// ---------------------------------------------------------------------
// Deleting here
// ---------------------------------------------------------------------

/// Bob's mailbox is full. Alice deletes the message on her own device.
#[test]
fn deleted_here_it_still_reaches_the_others() {
    let (_d, mut c) = pack(200);
    c.host.set_mail_limits(NONE);
    say(&mut c, "alice", "bob", "see you at eight");
    steps(&mut c, 60);
    let id = letters(&c, "alice", "bob")[0];
    c.node("alice").unwrap().core.private_forget(&id).unwrap();
    c.restart("alice").unwrap();
    c.host.set_mail_limits(MailLimits::default());
    c.run_until(6000, |c| c.nodes["alice"].core.private_all_done())
        .unwrap();
    steps(&mut c, 100);
    for who in ["bob", "bob2"] {
        assert_eq!(texts(&c, who, "alice"), ["see you at eight"], "{who}");
    }
    assert_eq!(texts(&c, "alice2", "bob"), ["see you at eight"]);
    assert_eq!(texts(&c, "alice", "bob"), ["Deleted"]);
    // Everybody has it: now it is gone here.
    let kept = files(&c.nodes["alice"].dir).remove(bag::FILE).unwrap();
    assert!(!has(&kept, b"see you at eight"));
}

/// Alice changes a message without a connection, and then deletes it on her
/// own device. The change is signed only after that.
#[test]
fn a_change_from_before_it_was_deleted_here_still_arrives() {
    let (_d, mut c) = pack(232);
    say(&mut c, "alice", "bob", "see you at eight");
    steps(&mut c, 60);
    c.cut("alice").unwrap();
    c.run_until(2000, |c| {
        *c.nodes["alice"].core.auth() == AuthState::Offline
    })
    .unwrap();
    let target = letters(&c, "alice", "bob")[0];
    let bob = c.identity("bob").unwrap();
    let core = &mut c.node("alice").unwrap().core;
    let talk = core.private_with(&bob);
    let text = "see you at nine".into();
    core.private_write(&talk, Content::Edit { target, text })
        .unwrap();
    assert_eq!(core.private_view(&bob).unsent.len(), 1);
    core.private_forget(&target).unwrap();
    c.reconnect("alice");
    c.run_until(3000, |c| c.nodes["alice"].core.private_all_done())
        .unwrap();
    steps(&mut c, 100);
    for (who, with) in [("bob", "alice"), ("alice2", "bob")] {
        assert_eq!(texts(&c, who, with), ["see you at nine"], "{who}");
    }
    assert_eq!(texts(&c, "alice", "bob"), ["Deleted"]);
    let kept = files(&c.nodes["alice"].dir).remove(bag::FILE).unwrap();
    assert!(!has(&kept, b"see you at"));
}

/// The same with a copy that has to be handed over once more.
#[test]
fn deleted_here_it_still_reaches_the_laptop() {
    let (_d, mut c) = pack(201);
    c.go_offline("alice2").unwrap();
    say(&mut c, "alice", "bob", "see you at eight");
    steps(&mut c, 60);
    let id = letters(&c, "alice", "bob")[0];
    c.node("alice").unwrap().core.private_forget(&id).unwrap();
    c.restart_host().unwrap();
    steps(&mut c, 300);
    c.come_back("alice2").unwrap();
    steps(&mut c, 300);
    assert_eq!(texts(&c, "alice2", "bob"), ["see you at eight"]);
}

/// What can't be helped: the server had it, Alice's app let go of the text,
/// and then the server is put back from an older copy.
#[test]
fn deleted_here_and_then_lost_by_the_server_shows_as_missing() {
    let (_d, mut c) = pack(229);
    c.go_offline("bob").unwrap();
    let backup = files(&c.host_dir);
    say(&mut c, "alice", "bob", "see you at eight");
    steps(&mut c, 100);
    let id = letters(&c, "alice", "bob")[0];
    c.node("alice").unwrap().core.private_forget(&id).unwrap();
    let kept = files(&c.nodes["alice"].dir).remove(bag::FILE).unwrap();
    assert!(!has(&kept, b"see you"), "nobody needs it any more");
    c.host.release_lock();
    let mailbox = c.host_dir.join(shelf::FILE);
    std::fs::write(mailbox, &backup[shelf::FILE]).unwrap();
    c.restart_host().unwrap();
    steps(&mut c, 300);
    c.come_back("bob").unwrap();
    steps(&mut c, 300);
    assert_eq!(texts(&c, "bob", "alice"), ["NoText"]);
    let alice = c.identity("alice").unwrap();
    assert_eq!(c.nodes["bob"].core.private_view(&alice).missing, 1);
}

// ---------------------------------------------------------------------
// Junk
// ---------------------------------------------------------------------

/// Letters "from Alice" that Carl signed with a key that he just made.
fn junk(c: &MemCommunity, n: u8, many: u64) {
    let k = SigningKey::from_seed([n; 32]);
    let bob = device(c, "bob");
    for n in 0..many {
        let mut l = letter(c, "alice", ["alice", "bob"], "junk");
        l.n = n + 1;
        bring(c, "bob", seal_for(c, "carl", &l.sign(&k, &SALT), &bob));
    }
}

/// How long Bob's app takes for one message in a channel while junk is
/// kept: run it in a release build and read what it prints.
#[test]
#[ignore = "a measurement"]
fn what_junk_costs() {
    let (_d, mut c) = pack(202);
    for n in 0..300 {
        let core = &mut c.node("dana").unwrap().core;
        core.set_profile(&format!("Dana {n}"), None).unwrap();
        steps(&mut c, 2);
    }
    c.settle(20_000).unwrap();
    let general = c.node("carl").unwrap().core.channel("general").unwrap();
    for many in [0, 2000] {
        junk(&c, 99, many);
        let start = std::time::Instant::now();
        steps(&mut c, 5);
        println!("{many} letters come: {:?}", start.elapsed());
        let start = std::time::Instant::now();
        for n in 0..5 {
            let core = &mut c.node("carl").unwrap().core;
            core.queue(general, draft(&format!("{n}"))).unwrap();
            steps(&mut c, 40);
        }
        println!("{many} letters: {:?} for each message", start.elapsed() / 5);
    }
}

/// An envelope with a letter of a later version, signed with `key`.
fn later(c: &MemCommunity, author: IdentityId, key: &SigningKey, n: u32) -> Vec<u8> {
    let mut e = Enc::new();
    let community = c.host.store().community();
    e.array(6).str("pooch private letter").u64(2);
    e.hash(&community).hash(&author).key(&key.public());
    e.bytes(&[&n.to_be_bytes()[..], &[7; 12_000]].concat());
    let fields = e.into_bytes();
    let mut e = Enc::new();
    let sig = key.sign(&fields).0;
    e.array(3).bytes(&fields).bytes(&sig);
    e.opt(&None::<u8>, |_, _| {});
    let plain = pad(&e.into_bytes()).unwrap();
    let to = device(c, "bob");
    let core = &c.nodes["carl"].core;
    let log = KeyLog::read(core.store());
    let leaf = pooch_group::Leaf {
        identity: c.identity("bob").unwrap(),
        device: to,
    };
    let info = envelope_info(&community, &to);
    let now = crate::entries::now_ms();
    let engine = core.groups.engine();
    join(engine.seal_to(&log, &leaf, now, &info, &plain).unwrap())
}

fn kept_bytes(c: &MemCommunity, who: &str) -> usize {
    files(&c.nodes[who].dir).remove(bag::FILE).unwrap().len()
}

#[test]
fn junk_from_a_newer_pooch_isnt_kept_without_a_member_who_signed_it() {
    let (_d, mut c) = pack(203);
    let alice = c.identity("alice").unwrap();
    let before = kept_bytes(&c, "bob");
    for n in 0..20 {
        let by = SigningKey::from_seed([99; 32]);
        bring(&c, "bob", later(&c, alice, &by, n));
    }
    steps(&mut c, 40);
    let r = c.nodes["bob"].core.private_unreadable();
    assert_eq!((r.unopened, r.newer), (20, 0));
    assert!(kept_bytes(&c, "bob") < before + 20_000);
}

#[test]
fn one_member_cant_fill_the_disk_with_letters_from_a_newer_pooch() {
    let (_d, mut c) = pack(204);
    let [alice, carl] = ["alice", "carl"].map(|p| c.identity(p).unwrap());
    for n in 0..300 {
        bring(&c, "bob", later(&c, carl, &key(&c, "carl"), n));
    }
    bring(&c, "bob", later(&c, alice, &key(&c, "alice"), 1));
    steps(&mut c, 40);
    assert!(kept_bytes(&c, "bob") < 3 << 20);
    let r = c.nodes["bob"].core.private_unreadable();
    assert_eq!(r.newer + r.unopened, 301, "each is counted");
    assert!(r.newer > 100);
}

// ---------------------------------------------------------------------
// Without its text
// ---------------------------------------------------------------------

/// Carl gives Bob a letter of Alice's without what it said. Alice took
/// nothing back.
#[test]
fn nobody_else_makes_a_message_look_taken_back() {
    let (_d, mut c, talk) = group(205);
    let mut l = odd(&c, "alice", &talk, message("to all"));
    l.n = 2;
    let mut bare = l.sign(&key(&c, "alice"), &SALT);
    assert!(bare.strip());
    let bob = device(&c, "bob");
    hand_over(&c, "carl", bob, seal_for(&c, "carl", &bare, &bob));
    steps(&mut c, 40);
    assert_eq!(shown(&c, "bob", &talk), ["hello all", "NoText"]);
    assert_eq!(c.nodes["bob"].core.private_view_of(&talk).missing, 1);
}

#[test]
fn a_change_without_its_text_changes_nothing() {
    let (_d, mut c, talk) = group(206);
    let first = c.nodes["alice"].core.private_view_of(&talk).messages[0].id;
    let edit = Content::Edit {
        target: first,
        text: "hello you".into(),
    };
    let mut l = odd(&c, "alice", &talk, edit);
    l.n = 2;
    let real = l.sign(&key(&c, "alice"), &SALT);
    let mut bare = real.clone();
    assert!(bare.strip());
    let bob = device(&c, "bob");
    hand_over(&c, "carl", bob, seal_for(&c, "carl", &bare, &bob));
    steps(&mut c, 40);
    assert_eq!(shown(&c, "bob", &talk), ["hello all"]);
    assert_eq!(c.nodes["bob"].core.private_view_of(&talk).missing, 1);
    hand_over(&c, "carl", bob, seal_for(&c, "carl", &real, &bob));
    steps(&mut c, 40);
    assert_eq!(shown(&c, "bob", &talk), ["hello you (edited)"]);
    assert_eq!(c.nodes["bob"].core.private_view_of(&talk).missing, 0);
}

/// The bare one came before Alice's phone was removed, the text after. The
/// hash of the text was signed and here before.
#[test]
fn a_text_that_comes_after_the_removal_belongs_to_its_letter() {
    let (_d, mut c, talk) = group(207);
    let mut l = odd(&c, "alice", &talk, message("to all"));
    (l.n, l.parents) = (1, Vec::new());
    let real = l.sign(&key(&c, "alice2"), &SALT);
    let mut bare = real.clone();
    assert!(bare.strip());
    let bob = device(&c, "bob");
    hand_over(&c, "carl", bob, seal_for(&c, "carl", &bare, &bob));
    steps(&mut c, 40);
    let old = device(&c, "alice2");
    let core = &mut c.node("alice").unwrap().core;
    core.remove_device(&old, OnPurpose::default()).unwrap();
    steps(&mut c, 100);
    hand_over(&c, "carl", bob, seal_for(&c, "carl", &real, &bob));
    steps(&mut c, 40);
    assert!(shown(&c, "bob", &talk).contains(&"to all".to_string()));
}

// ---------------------------------------------------------------------
// A wrong clock
// ---------------------------------------------------------------------

/// Alice's clock is a year ahead for a moment. What waits for her laptop
/// is still handed over again when the server was started anew.
#[test]
fn a_wrong_clock_doesnt_forget_what_is_under_way() {
    let (_d, mut c) = pack(212);
    c.go_offline("alice2").unwrap();
    say(&mut c, "alice", "bob", "hello");
    steps(&mut c, 60);
    c.node("alice").unwrap().core.set_clock(ahead);
    steps(&mut c, 5);
    // A start counts as a day, and not as four hundred.
    c.restart("alice").unwrap();
    c.node("alice").unwrap().core.set_clock(ahead);
    c.restart_host().unwrap();
    steps(&mut c, 300);
    let now = crate::entries::now_ms;
    c.node("alice").unwrap().core.set_clock(now);
    c.come_back("alice2").unwrap();
    steps(&mut c, 600);
    assert_eq!(texts(&c, "alice2", "bob"), ["hello"]);
}

#[test]
fn a_wrong_clock_drops_no_letter_that_waits() {
    let (_d, mut c) = pack(213);
    // One that doesn't count: its device is gone.
    let l = letter(&c, "bob", ["alice", "bob"], "late");
    let (phone, old_key) = (device(&c, "bob2"), key(&c, "bob2"));
    let core = &mut c.node("bob").unwrap().core;
    core.remove_device(&phone, OnPurpose::default()).unwrap();
    steps(&mut c, 100);
    give_as(&c, l, &old_key);
    steps(&mut c, 40);
    let held = |c: &MemCommunity| c.nodes["alice"].core.private.describe().contains("held 1 ");
    assert!(held(&c));
    c.node("alice").unwrap().core.set_clock(ahead);
    let general = c.node("carl").unwrap().core.channel("general").unwrap();
    let core = &mut c.node("carl").unwrap().core;
    core.queue(general, draft("hi")).unwrap();
    let dana = &mut c.node("dana").unwrap().core;
    dana.set_profile("Dana the Great", None).unwrap();
    steps(&mut c, 100);
    assert!(held(&c));
}

fn give_as(c: &MemCommunity, l: Letter, by: &SigningKey) {
    let alice = device(c, "alice");
    hand_over(
        c,
        "carl",
        alice,
        seal_for(c, "carl", &l.sign(by, &SALT), &alice),
    );
}

// ---------------------------------------------------------------------
// Taken back in time
// ---------------------------------------------------------------------

/// Written without a connection and thrown away: there never was anything.
#[test]
fn what_isnt_signed_yet_leaves_no_trace() {
    let (_d, mut c) = pack(220);
    c.cut("alice").unwrap();
    c.run_until(2000, |c| {
        *c.nodes["alice"].core.auth() == AuthState::Offline
    })
    .unwrap();
    say(&mut c, "alice", "bob", "a stupid idea");
    say(&mut c, "alice", "bob", "a good one");
    let bob = c.identity("bob").unwrap();
    let core = &mut c.node("alice").unwrap().core;
    let item = core.private_view(&bob).unsent[0].item;
    core.private_discard(item).unwrap();
    let kept = files(&c.nodes["alice"].dir).remove(bag::FILE).unwrap();
    assert!(!has(&kept, b"stupid"));
    c.restart("alice").unwrap();
    c.reconnect("alice");
    c.run_until(3000, |c| texts(c, "bob", "alice") == ["a good one"])
        .unwrap();
    let id = letters(&c, "bob", "alice")[0];
    assert_eq!(c.nodes["bob"].core.private.letter(&id).n, 1);
}

/// Without the author's own deletion a letter without its text is one that
/// is missing. With it, nothing is.
#[test]
fn only_its_author_can_make_a_letter_vanish() {
    let (_d, mut c, talk) = group(221);
    let mut l = odd(&c, "alice", &talk, message("oops"));
    l.n = 2;
    let mut bare = l.sign(&key(&c, "alice"), &SALT);
    assert!(bare.strip());
    let bob = device(&c, "bob");
    hand_over(&c, "carl", bob, seal_for(&c, "carl", &bare, &bob));
    steps(&mut c, 40);
    let missing = |c: &MemCommunity| c.nodes["bob"].core.private_view_of(&talk).missing;
    let target = bare.id();
    for (by, n, left) in [("carl", 1, 1), ("alice", 3, 0)] {
        let mut l = odd(&c, by, &talk, Content::Delete { target });
        (l.n, l.parents) = (n, vec![target]);
        give(&c, by, l, "bob");
        steps(&mut c, 40);
        assert_eq!(missing(&c), left, "{by}");
        let there = shown(&c, "bob", &talk);
        assert_eq!(there.len(), 1 + left as usize, "{by}: {there:?}");
    }
}

/// A message, a change to it and its deletion, in every order.
#[test]
fn nothing_is_left_of_a_change_whatever_comes_first() {
    let (_d, mut c) = pack(233);
    let orders = [
        [0, 1, 2],
        [0, 2, 1],
        [1, 0, 2],
        [1, 2, 0],
        [2, 0, 1],
        [2, 1, 0],
    ];
    for (run, order) in orders.into_iter().enumerate() {
        let n = 3 * run as u64 + 1;
        let mut l = letter(&c, "bob", ["alice", "bob"], "my secret");
        (l.n, l.ts) = (n, n);
        let target = l.clone().sign(&key(&c, "bob"), &SALT).id();
        let mut edit = l.clone();
        let text = "my other secret".into();
        (edit.n, edit.content) = (n + 1, Content::Edit { target, text });
        let mut gone = l.clone();
        (gone.n, gone.content) = (n + 2, Content::Delete { target });
        let all = [l, edit, gone];
        for i in order {
            give(&c, "bob", all[i].clone(), "alice");
            steps(&mut c, 20);
        }
        let kept = files(&c.nodes["alice"].dir).remove(bag::FILE).unwrap();
        assert!(!has(&kept, b"secret"), "{order:?}");
    }
}

// ---------------------------------------------------------------------
// Judging
// ---------------------------------------------------------------------

/// Junk that can never count is looked at once and not kept.
#[test]
fn junk_is_judged_once() {
    let (_d, mut c) = pack(222);
    junk(&c, 99, 300);
    steps(&mut c, 40);
    let judged = |c: &MemCommunity| c.nodes["bob"].core.private.judgements;
    let r = c.nodes["bob"].core.private_unreadable();
    assert_eq!((r.refused, r.waiting, judged(&c)), (300, 0, 300));
    assert!(c.nodes["bob"].core.private.describe().contains("held 0 "));
    let general = c.node("carl").unwrap().core.channel("general").unwrap();
    for n in 0..10 {
        let core = &mut c.node("carl").unwrap().core;
        core.queue(general, draft(&format!("{n}"))).unwrap();
        steps(&mut c, 20);
    }
    assert_eq!(judged(&c), 300);
    c.restart("bob").unwrap();
    steps(&mut c, 40);
    assert_eq!(c.nodes["bob"].core.private_unreadable().refused, 300);
}

/// A refused letter is kept, because something can still come that lets it
/// count. New statements can't, so they aren't asked for it again.
#[test]
fn a_refused_letter_isnt_judged_at_every_message() {
    let (_d, mut c) = pack(231);
    let l = letter(&c, "bob", ["alice", "bob"], "late");
    let (phone, old_key) = (device(&c, "bob2"), key(&c, "bob2"));
    let core = &mut c.node("bob").unwrap().core;
    core.remove_device(&phone, OnPurpose::default()).unwrap();
    steps(&mut c, 100);
    give_as(&c, l, &old_key);
    steps(&mut c, 40);
    assert_eq!(c.nodes["alice"].core.private_unreadable().refused, 1);
    let judged = |c: &MemCommunity| c.nodes["alice"].core.private.judgements;
    let before = judged(&c);
    let said = c.nodes["alice"].core.store().statement_ids();
    let general = c.node("carl").unwrap().core.channel("general").unwrap();
    for n in 0..5 {
        let core = &mut c.node("carl").unwrap().core;
        core.queue(general, draft(&format!("{n}"))).unwrap();
        steps(&mut c, 20);
    }
    assert_ne!(c.nodes["alice"].core.store().statement_ids(), said);
    assert_eq!(judged(&c), before);
}

/// Bob gets a letter whose heads he doesn't know yet, and then junk of the
/// same kind, with a new key for each. What he can't judge is limited for
/// each device, and for all unknown ones together.
#[test]
fn a_letter_that_waits_survives_junk() {
    let (_d, mut c) = pack(223);
    let not_yet = |l: &mut Letter| l.heads = vec![Hash([1; 32])];
    let mut l = letter(&c, "alice", ["alice", "bob"], "early");
    not_yet(&mut l);
    let bob = device(&c, "bob");
    let honest = l.sign(&key(&c, "alice"), &SALT);
    bring(&c, "bob", seal_for(&c, "alice", &honest, &bob));
    steps(&mut c, 5);
    for n in 0..260u64 {
        let mut l = letter(&c, "alice", ["alice", "bob"], "junk");
        not_yet(&mut l);
        l.n = n + 1;
        let mut seed = [9; 32];
        seed[..8].copy_from_slice(&n.to_be_bytes());
        // Every other one with a new key, the others with his own.
        let by = if n % 13 > 0 {
            l.author = c.identity("carl").unwrap();
            l.people = vec![l.author, c.identity("bob").unwrap()];
            key(&c, "carl")
        } else {
            SigningKey::from_seed(seed)
        };
        bring(&c, "bob", seal_for(&c, "carl", &l.sign(&by, &SALT), &bob));
    }
    for n in 0..60u8 {
        let mut l = letter(&c, "alice", ["alice", "bob"], "junk");
        not_yet(&mut l);
        let by = SigningKey::from_seed([100 + n; 32]);
        // It waited at some removal, which says nothing about whose it is.
        let e = seal_for(&c, "carl", &l.sign(&by, &SALT), &bob);
        let id = hash_blake3(&e);
        let way = pooch_wire::posted::tree(&[1; 32], &[id]).1.remove(&id);
        bring_with(&c, "bob", e, way);
    }
    steps(&mut c, 40);
    let core = &c.nodes["bob"].core;
    assert!(core.private.holds(&honest.id()));
    let r = core.private_unreadable();
    assert_eq!(r.waiting, 1 + 200 + 50);
    assert_eq!(r.waiting + r.unopened, 321, "each is counted");
}

// ---------------------------------------------------------------------
// The format
// ---------------------------------------------------------------------

/// The server tells Bob's app and Alice's different things about the time
/// when a device was removed.
#[test]
fn a_letter_shows_that_the_server_says_different_things() {
    let (_d, mut c) = pack(224);
    c.link_device("carl2", "carl").unwrap();
    c.settle(20_000).unwrap();
    let carl2 = device(&c, "carl2");
    let core = &mut c.node("carl").unwrap().core;
    core.remove_device(&carl2, OnPurpose::default()).unwrap();
    c.go_offline("carl2").unwrap();
    steps(&mut c, 200);
    say(&mut c, "bob", "alice", "hi");
    steps(&mut c, 40);
    let bob = c.identity("bob").unwrap();
    let marks = |c: &MemCommunity| {
        let v = c.nodes["alice"].core.private_view(&bob);
        let marks = v.messages.iter().map(|m| m.told_otherwise);
        marks.collect::<Vec<_>>()
    };
    assert_eq!(marks(&c), [false]);
    let id = letters(&c, "alice", "bob")[0];
    let mut l = c.nodes["alice"].core.private.letter(&id).clone();
    let named = l.stated.unwrap();
    assert_eq!(named.device, c.host.profile().device.public());
    let store = c.nodes["alice"].core.store();
    assert!(store.has_statement(&named.id), "she has it as well");
    // What Bob's app would write if it had been told something else.
    (l.n, l.parents) = (2, vec![id]);
    l.stated = Some(Stated {
        id: Hash([5; 32]),
        ..named
    });
    give(&c, "bob", l, "alice");
    steps(&mut c, 40);
    assert_eq!(marks(&c), [false, true]);
}

/// Alice has an old phone in the community that never signed in.
#[test]
fn a_letter_says_who_was_left_out() {
    let (_d, mut c) = pack(225);
    let new = SigningKey::from_seed([77; 32]).public();
    let alice = c.identity("alice").unwrap();
    let body = Body::DeviceAdd(pooch_wire::body::DeviceChange { device: new });
    let store = c.nodes["alice"].core.store();
    let (on, community) = (store.membership().heads(), store.community());
    let now = crate::entries::now_ms();
    let e = crate::entries::entry_on(on, community, &key(&c, "alice"), alice, 900, &body, now);
    c.node("alice").unwrap().core.receive_unanchored(e.bytes());
    steps(&mut c, 200);
    say(&mut c, "bob", "alice", "hi");
    steps(&mut c, 60);
    for who in ["alice", "bob"] {
        let with = if who == "alice" { "bob" } else { "alice" };
        let v = c.nodes[who].core.private_view(&c.identity(with).unwrap());
        assert_eq!(v.messages[0].left_out, [new], "{who}");
    }
}

/// A message with something more in it, a kind that needn't be mentioned
/// and one that must.
#[test]
fn an_older_app_shows_what_it_can() {
    let (_d, mut c) = pack(226);
    let mut e = Enc::new();
    e.array(2).str("look at this").u64(5);
    let more = Content::Unknown {
        kind: 1,
        about: None,
        body: e.into_bytes(),
    };
    let unknown = Content::Unknown {
        kind: 99,
        about: None,
        body: vec![1],
    };
    let all = [(more, false), (unknown.clone(), true), (unknown, false)];
    for (n, (content, quiet)) in all.into_iter().enumerate() {
        let mut l = letter(&c, "bob", ["alice", "bob"], "");
        (l.n, l.ts) = (n as u64 + 1, n as u64);
        (l.content, l.quiet) = (content, quiet);
        give(&c, "bob", l, "alice");
        steps(&mut c, 40);
    }
    assert_eq!(texts(&c, "alice", "bob"), ["look at this", "NeedsNewer"]);
    let v = c.nodes["alice"]
        .core
        .private_view(&c.identity("bob").unwrap());
    assert_eq!((v.messages[0].more, v.missing), (true, 0));
}

// ---------------------------------------------------------------------
// Copies
// ---------------------------------------------------------------------

/// The server had to let go of copies. The app that sent them hears it and
/// hands them over again.
#[test]
fn copies_that_had_to_go_come_again() {
    let (_d, mut c) = pack(227);
    for who in ["alice2", "bob2"] {
        c.go_offline(who).unwrap();
    }
    for n in 0..4 {
        say(&mut c, "alice", "bob", &format!("{n}"));
        steps(&mut c, 40);
    }
    c.host.set_mail_limits(MailLimits {
        all_copies: 4 * SIZES[0],
        ..MailLimits::default()
    });
    say(&mut c, "bob", "alice", "one of mine");
    steps(&mut c, 40);
    let done = |c: &MemCommunity, who: &str| c.nodes[who].core.private_all_done();
    assert!(!done(&c, "alice") && !done(&c, "bob"));
    let todo = |c: &MemCommunity, who: &str| c.nodes[who].core.private.describe();
    assert!(todo(&c, "alice").contains("todo 1"), "one had to go");
    assert!(todo(&c, "bob").contains("todo 0"), "Bob's was taken");
    c.host.set_mail_limits(MailLimits::default());
    c.come_back("alice2").unwrap();
    c.run_until(4000, |c| texts(c, "alice2", "bob").len() == 5)
        .unwrap();
}

/// A laptop that is off for more than 90 days.
#[test]
fn what_a_laptop_never_got_is_counted() {
    let (_d, mut c) = pack(228);
    c.go_offline("alice2").unwrap();
    say(&mut c, "alice", "bob", "hi");
    steps(&mut c, 60);
    let core = &mut c.node("alice").unwrap().core;
    core.private.skip_days(100);
    c.restart_host().unwrap();
    steps(&mut c, 300);
    let core = &c.nodes["alice"].core;
    assert_eq!(core.private_undelivered(), 1);
    assert!(core.private_all_done());
}
