//! What must hold over a long time and with somebody who means harm: no
//! junk that stays or is looked at again and again, nobody who uses up the
//! room of others, and nothing that is deleted for others by mistake.

use pooch_wire::body::Body;
use pooch_wire::codec::Enc;

use super::format::give;
use super::kinds::{group, message, odd, shown, write};
use super::letter::Stated;
use super::*;

const NONE: MailLimits = MailLimits {
    points: 10_000,
    slots: 0,
    each: 0,
    all_slots: 1_000_000,
    least: 0,
    out: 200,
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

/// There is room for one envelope and no more.
const ONE: MailLimits = MailLimits {
    slots: 1,
    each: 200,
    ..NONE
};

fn forget(c: &mut MemCommunity, who: &str, id: &LetterId) -> Forgotten {
    let core = &mut c.node(who).unwrap().core;
    let would = core.private_would_forget(id);
    assert_eq!(core.private_forget(id).unwrap(), would, "as it said");
    would
}

/// Whether `who`'s app was told to look again.
fn hears(c: &mut MemCommunity, who: &str) -> bool {
    let core = &mut c.node(who).unwrap().core;
    let all: Vec<CoreEvent> = std::iter::from_fn(|| core.next_event()).collect();
    all.contains(&CoreEvent::PrivateChanged)
}

fn on_disk(c: &MemCommunity, who: &str, text: &str) -> bool {
    let kept = kept(c, who);
    has(&kept, text.as_bytes())
}

/// Bob's mailbox is full, so nobody has the message. Alice deletes it on her
/// own device: it is never sent, its text is gone from the disk at once, and
/// nobody misses anything.
#[test]
fn deleted_before_anybody_has_it_is_never_sent() {
    let (_d, mut c) = pack(200);
    c.host.set_mail_limits(NONE);
    say(&mut c, "alice", "bob", "a stupid idea");
    steps(&mut c, 60);
    let id = letters(&c, "alice", "bob")[0];
    assert_eq!(forget(&mut c, "alice", &id), Forgotten::NeverSent);
    assert!(!on_disk(&c, "alice", "stupid"));
    assert_eq!(
        texts(&c, "alice", "bob"),
        [""; 0],
        "as if it had never been"
    );
    c.restart("alice").unwrap();
    assert!(!on_disk(&c, "alice", "stupid"));
    c.host.set_mail_limits(MailLimits::default());
    say(&mut c, "alice", "bob", "a good one");
    c.run_until(6000, |c| c.nodes["alice"].core.private_all_done())
        .unwrap();
    steps(&mut c, 100);
    let (alice, bob) = (c.identity("alice").unwrap(), c.identity("bob").unwrap());
    for (who, with) in [("bob", alice), ("bob2", alice), ("alice2", bob)] {
        let v = c.nodes[who].core.private_view(&with, ALL_OF_IT);
        assert_eq!(v.missing, 0, "{who}");
        let last = v.messages.last().unwrap();
        assert_eq!(last.shown, Shown::Text("a good one".into()), "{who}");
        if who != "alice2" {
            assert_eq!(v.messages.len(), 1, "{who}");
        }
    }
    let v = c.nodes["alice"].core.private_view(&bob, ALL_OF_IT);
    assert_eq!((v.messages.len(), v.unsent.len()), (1, 0));
}

/// The same without a connection for weeks: it still isn't sent later.
#[test]
fn never_sent_holds_after_weeks_without_a_connection() {
    let (_d, mut c) = pack(240);
    c.host.set_mail_limits(NONE);
    say(&mut c, "alice", "bob", "a stupid idea");
    steps(&mut c, 60);
    c.cut("alice").unwrap();
    let id = letters(&c, "alice", "bob")[0];
    assert_eq!(forget(&mut c, "alice", &id), Forgotten::NeverSent);
    let core = &mut c.node("alice").unwrap().core;
    core.set_clock(|| crate::entries::now_ms() + 30 * 86_400_000);
    steps(&mut c, 60);
    c.host.set_mail_limits(MailLimits::default());
    c.reconnect("alice");
    c.run_until(6000, |c| c.nodes["alice"].core.private_all_done())
        .unwrap();
    steps(&mut c, 100);
    let alice = c.identity("alice").unwrap();
    for who in ["bob", "bob2"] {
        let v = c.nodes[who].core.private_view(&alice, ALL_OF_IT);
        assert_eq!((v.messages.len(), v.missing), (0, 0), "{who}");
    }
}

/// Alice's app handed it over and never heard whether the server has it. It
/// says that it may be out. She can take it back afterwards, for everybody.
#[test]
fn what_may_be_out_can_be_taken_back_after_deleting_it_here() {
    let (_d, mut c) = pack(241);
    say(&mut c, "alice", "bob", "see you at eight");
    steps(&mut c, 2);
    c.cut("alice").unwrap();
    steps(&mut c, 40);
    assert_eq!(texts(&c, "bob", "alice"), ["see you at eight"]);
    assert!(matches!(
        states(&c, "alice", "bob")[0],
        PrivateState::Sending(_)
    ));
    let id = letters(&c, "alice", "bob")[0];
    let out = Forgotten::OnItsWay { to_others: true };
    assert_eq!(forget(&mut c, "alice", &id), out);
    assert_eq!(texts(&c, "alice", "bob"), ["DeletedHere"]);
    c.restart("alice").unwrap();
    let talk = c.nodes["alice"]
        .core
        .private_with(&c.identity("bob").unwrap());
    c.node("alice")
        .unwrap()
        .core
        .private_write(&talk, Content::Delete { target: id })
        .unwrap();
    c.reconnect("alice");
    c.run_until(6000, |c| c.nodes["alice"].core.private_all_done())
        .unwrap();
    steps(&mut c, 100);
    assert_eq!(texts(&c, "bob", "alice"), ["Deleted"]);
    assert!(!on_disk(&c, "alice", "see you"));
    // Once is enough.
    let core = &mut c.node("alice").unwrap().core;
    let again = core.private_write(&talk, Content::Delete { target: id });
    assert!(again.is_err());
}

/// The app was closed before it heard whether the server had it. After that
/// it doesn't say that nobody can have it, and neither does the next no.
#[test]
fn after_a_start_it_may_be_out() {
    let (_d, mut c) = pack(251);
    say(&mut c, "alice", "bob", "see you at eight");
    steps(&mut c, 2);
    c.cut("alice").unwrap();
    c.restart("alice").unwrap();
    let id = letters(&c, "alice", "bob")[0];
    let out = Forgotten::OnItsWay { to_others: true };
    assert_eq!(c.nodes["alice"].core.private_would_forget(&id), out);
    c.host.set_mail_limits(NONE);
    c.reconnect("alice");
    steps(&mut c, 300);
    assert_eq!(texts(&c, "bob", "alice"), ["see you at eight"]);
    assert_ne!(forget(&mut c, "alice", &id), Forgotten::NeverSent);
}

/// In a group some have it and for the others there is no room.
#[test]
fn what_one_of_them_has_is_out() {
    let (_d, mut c, talk) = group(252);
    for who in ["bob", "bob2", "carl"] {
        c.go_offline(who).unwrap();
    }
    c.host.set_mail_limits(ONE);
    write(&mut c, "alice", &talk, message("see you at eight"));
    steps(&mut c, 60);
    assert_eq!(slots(&c.host_dir).len(), 2, "one for each person");
    let id = c.nodes["alice"]
        .core
        .private_view_of(&talk, ALL_OF_IT)
        .messages[1]
        .id;
    let out = Forgotten::OnItsWay { to_others: true };
    assert_eq!(forget(&mut c, "alice", &id), out);
}

/// One of Bob's devices can get it and the other can't yet. It reaches that
/// one too, although Alice deleted it on her own.
#[test]
fn deleted_here_it_still_reaches_the_others() {
    let (_d, mut c) = pack(242);
    c.go_offline("bob").unwrap();
    c.go_offline("bob2").unwrap();
    c.host.set_mail_limits(ONE);
    say(&mut c, "alice", "bob", "see you at eight");
    steps(&mut c, 60);
    assert_eq!(slots(&c.host_dir).len(), 1);
    let id = letters(&c, "alice", "bob")[0];
    let out = Forgotten::OnItsWay { to_others: true };
    assert_eq!(forget(&mut c, "alice", &id), out);
    c.restart("alice").unwrap();
    c.host.set_mail_limits(MailLimits::default());
    c.come_back("bob").unwrap();
    c.come_back("bob2").unwrap();
    c.run_until(6000, |c| c.nodes["alice"].core.private_all_done())
        .unwrap();
    steps(&mut c, 100);
    for who in ["bob", "bob2"] {
        assert_eq!(texts(&c, who, "alice"), ["see you at eight"], "{who}");
    }
    assert_eq!(texts(&c, "alice", "bob"), ["DeletedHere"]);
    // Everybody has it: now it is gone here.
    assert!(!on_disk(&c, "alice", "see you at eight"));
}

/// Whatever becomes of it, the text of what was deleted here is gone after
/// 90 days, and at once if nobody is left who could get it.
#[test]
fn text_that_was_deleted_here_never_stays_for_good() {
    for gone in [false, true] {
        let (_d, mut c) = pack(243);
        c.go_offline("bob").unwrap();
        c.go_offline("bob2").unwrap();
        c.host.set_mail_limits(ONE);
        say(&mut c, "alice", "bob", "see you at eight");
        steps(&mut c, 60);
        let id = letters(&c, "alice", "bob")[0];
        let out = Forgotten::OnItsWay { to_others: true };
        assert_eq!(forget(&mut c, "alice", &id), out);
        assert!(on_disk(&c, "alice", "see you"), "bob2 hasn't got it");
        if gone {
            let bob = c.identity("bob").unwrap();
            let core = &mut c.node("owner").unwrap().core;
            core.ban_member(bob, BanWith::default()).unwrap();
            steps(&mut c, 1500);
        } else {
            c.cut("alice").unwrap();
            c.restart("alice").unwrap();
            let core = &mut c.node("alice").unwrap().core;
            core.private.skip_days(92);
            core.set_clock(|| crate::entries::now_ms() + 93 * 86_400_000);
            steps(&mut c, 3);
        }
        assert!(!on_disk(&c, "alice", "see you"), "gone: {gone}");
    }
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
    let v = core.private_view(&bob, ALL_OF_IT);
    assert!(v.messages[0].change.is_some());
    core.private_forget(&target).unwrap();
    c.reconnect("alice");
    c.run_until(3000, |c| c.nodes["alice"].core.private_all_done())
        .unwrap();
    steps(&mut c, 100);
    for (who, with) in [("bob", "alice"), ("alice2", "bob")] {
        assert_eq!(texts(&c, who, with), ["see you at nine"], "{who}");
    }
    assert_eq!(texts(&c, "alice", "bob"), ["DeletedHere"]);
    let kept = kept(&c, "alice");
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
    let kept = kept(&c, "alice");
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
    assert_eq!(
        c.nodes["bob"].core.private_view(&alice, ALL_OF_IT).missing,
        1
    );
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
    files(&c.nodes[who].dir)[bag::FILE].len()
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
    assert!(hears(&mut c, "bob"));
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
    assert_eq!(
        c.nodes["bob"]
            .core
            .private_view_of(&talk, ALL_OF_IT)
            .missing,
        1
    );
}

#[test]
fn a_change_without_its_text_changes_nothing() {
    let (_d, mut c, talk) = group(206);
    let first = c.nodes["alice"]
        .core
        .private_view_of(&talk, ALL_OF_IT)
        .messages[0]
        .id;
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
    assert_eq!(
        c.nodes["bob"]
            .core
            .private_view_of(&talk, ALL_OF_IT)
            .missing,
        1
    );
    hand_over(&c, "carl", bob, seal_for(&c, "carl", &real, &bob));
    steps(&mut c, 40);
    assert_eq!(shown(&c, "bob", &talk), ["hello you (edited)"]);
    assert_eq!(
        c.nodes["bob"]
            .core
            .private_view_of(&talk, ALL_OF_IT)
            .missing,
        0
    );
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
    let item = core.private_view(&bob, ALL_OF_IT).unsent[0].item;
    core.private_discard(item).unwrap();
    let kept = kept(&c, "alice");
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
    let missing = |c: &MemCommunity| {
        c.nodes["bob"]
            .core
            .private_view_of(&talk, ALL_OF_IT)
            .missing
    };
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
        let kept = kept(&c, "alice");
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
        let v = c.nodes["alice"].core.private_view(&bob, ALL_OF_IT);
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

/// A change that never went out, to a message that is deleted here or taken
/// back: its text doesn't stay either.
#[test]
fn an_unsent_change_goes_with_its_message() {
    for back in [false, true] {
        let (_d, mut c) = pack(250);
        say(&mut c, "alice", "bob", "see you at eight");
        steps(&mut c, 60);
        c.cut("alice").unwrap();
        steps(&mut c, 20);
        let target = letters(&c, "alice", "bob")[0];
        let talk = c.nodes["alice"]
            .core
            .private_with(&c.identity("bob").unwrap());
        let text = "see you at nine".into();
        write(&mut c, "alice", &talk, Content::Edit { target, text });
        assert!(on_disk(&c, "alice", "at nine"));
        if back {
            write(&mut c, "alice", &talk, Content::Delete { target });
            // Twice is the same as once.
            write(&mut c, "alice", &talk, Content::Delete { target });
            let bob = c.identity("bob").unwrap();
            let v = c.nodes["alice"].core.private_view(&bob, ALL_OF_IT);
            assert!(v.messages[0].change.is_some());
            let all = c.nodes["alice"].core.private.describe();
            assert!(all.contains("items 1 "), "{all}");
        } else {
            forget(&mut c, "alice", &target);
            let core = &mut c.node("alice").unwrap().core;
            core.set_clock(|| crate::entries::now_ms() + 60 * 86_400_000);
            steps(&mut c, 3);
        }
        assert!(!on_disk(&c, "alice", "at nine"), "{back}");
    }
}

/// Gives `who` devices that never sign in.
pub(super) fn links(c: &mut MemCommunity, who: &str, seeds: std::ops::Range<u8>) -> Vec<PublicKey> {
    let id = c.identity(who).unwrap();
    let mut out = Vec::new();
    for (n, seed) in seeds.enumerate() {
        let new = SigningKey::from_seed([seed; 32]).public();
        let body = Body::DeviceAdd(pooch_wire::body::DeviceChange { device: new });
        let store = c.nodes[who].core.store();
        let (on, community) = (store.membership().heads(), store.community());
        let (now, seq) = (crate::entries::now_ms(), 900 + n as u64);
        let e = crate::entries::entry_on(on, community, &key(c, who), id, seq, &body, now);
        c.node(who).unwrap().core.receive_unanchored(e.bytes());
        out.push(new);
    }
    steps(c, 200);
    out
}

/// Alice has an old phone in the community that never signed in. Bob has one
/// too, which is nobody else's business.
#[test]
fn a_letter_says_who_was_left_out() {
    let (_d, mut c) = pack(225);
    let new = links(&mut c, "alice", 77..78);
    links(&mut c, "bob", 78..79);
    say(&mut c, "bob", "alice", "hi");
    steps(&mut c, 60);
    for who in ["alice", "bob"] {
        let with = if who == "alice" { "bob" } else { "alice" };
        let v = c.nodes[who]
            .core
            .private_view(&c.identity(with).unwrap(), ALL_OF_IT);
        assert_eq!(v.messages[0].left_out, new, "{who}");
        assert_eq!(v.messages[0].left_out_all, 1, "{who}");
    }
}

/// Carl has so many of them that Alice's doesn't fit into the list. The
/// letter says that there are more.
#[test]
fn nobody_hides_that_others_were_left_out() {
    let (_d, mut c, talk) = group(244);
    links(&mut c, "carl", 100..114);
    links(&mut c, "alice", 77..78);
    write(&mut c, "bob", &talk, message("hi"));
    steps(&mut c, 60);
    for who in ["alice", "carl"] {
        let v = c.nodes[who].core.private_view_of(&talk, ALL_OF_IT);
        let m = v.messages.last().unwrap();
        assert_eq!((m.left_out.len(), m.left_out_all), (12, 15), "{who}");
    }
}

/// A later version says more with a deletion and a reaction. They still do
/// what they are for.
#[test]
fn a_deletion_works_whatever_comes_with_it() {
    let (_d, mut c) = pack(245);
    let alice = c.identity("alice").unwrap();
    let mut l = letter(&c, "bob", ["alice", "bob"], "never mind");
    let target = l.clone().sign(&key(&c, "bob"), &SALT).id();
    give(&c, "bob", l.clone(), "alice");
    let mut e = Enc::new();
    e.array(3).str("🐶").bool(true).u64(5);
    let react = (4, e.into_bytes());
    let mut e = Enc::new();
    e.array(1).str("because");
    let about = Some(target);
    for (n, (kind, body)) in [react, (3, e.into_bytes())].into_iter().enumerate() {
        (l.n, l.ts) = (n as u64 + 2, n as u64 + 2);
        l.content = Content::Unknown { kind, about, body };
        give(&c, "bob", l.clone(), "alice");
        steps(&mut c, 40);
        c.restart("bob").unwrap();
        steps(&mut c, 100);
        let v = c.nodes["alice"]
            .core
            .private_view(&c.identity("bob").unwrap(), ALL_OF_IT);
        if n == 0 {
            assert_eq!(v.messages[0].reactions["🐶"].len(), 1);
        }
    }
    assert_eq!(texts(&c, "alice", "bob"), ["Deleted"]);
    assert!(!on_disk(&c, "alice", "never mind"));
    let _ = alice;
}

/// What may follow a deletion: nothing counts that is about a message which
/// its author took back, and everything else does. Whatever comes first,
/// everybody sees the same. Who never had the text isn't told that there
/// was one.
#[test]
fn nothing_counts_that_is_about_a_deleted_message() {
    let (_d, mut c, talk) = group(246);
    let mut rng = SimRng::new(246);
    for run in 0..30u64 {
        let first = 100 * run + 1;
        let who = |n: u64| ["alice", "bob", "carl"][(n % 3) as usize];
        let of = |by: &str, n: u64, content: Content| {
            let mut l = odd(&c, by, &talk, content);
            (l.n, l.ts, l.parents) = (n, 1_000 + n, Vec::new());
            l
        };
        let m = of("alice", first, message("my secret"));
        let target = m.clone().sign(&key(&c, "alice"), &SALT).id();
        let text = || "my other secret".to_string();
        let edit = |n| {
            of(
                "alice",
                first + n,
                Content::Edit {
                    target,
                    text: text(),
                },
            )
        };
        let back = |n| of("alice", first + n, Content::Delete { target });
        let (emoji, on) = ("🐶".to_string(), true);
        let react = of("bob", first, Content::React { target, emoji, on });
        let reply = Content::Message {
            text: format!("what? {run}"),
            reply_to: Some(target),
        };
        let reply = of("bob", first + 1, reply);
        let all = [m, edit(1), back(2), edit(3), back(4), react, reply];
        for to in ["alice2", "bob2", "carl"] {
            let mut order: Vec<usize> = (0..all.len()).collect();
            for i in (1..order.len()).rev() {
                order.swap(i, rng.index(i + 1));
            }
            for i in &order {
                let by = if *i < 5 { "alice" } else { "bob" };
                let s = all[*i].clone().sign(&key(&c, by), &SALT);
                let e = seal_for(&c, by, &s, &device(&c, to));
                hand_over(&c, by, device(&c, to), e);
                steps(&mut c, 4);
            }
            steps(&mut c, 20);
            let place = |i: usize| order.iter().position(|o| *o == i).unwrap();
            let had = place(0) < place(2).min(place(4));
            let v = c.nodes[to].core.private_view_of(&talk, ALL_OF_IT);
            let m = v.messages.iter().find(|m| m.id == target);
            assert_eq!(m.is_some(), had, "{order:?}");
            if let Some(m) = m {
                assert_eq!(m.shown, Shown::Deleted, "{order:?}");
                assert!(m.reactions.is_empty() && !m.edited, "{order:?}");
            }
            let reply = v.messages.iter().find(|m| m.reply_to == Some(target));
            let text = Shown::Text(format!("what? {run}"));
            assert_eq!(reply.unwrap().shown, text, "{order:?}");
            assert!(!on_disk(&c, to, "secret"), "{order:?}");
        }
        let _ = who;
    }
}

/// Nobody took it for 90 days. Alice is told, and can try again.
#[test]
fn what_nobody_takes_for_ninety_days_says_so() {
    let (_d, mut c) = pack(247);
    c.host.set_mail_limits(NONE);
    say(&mut c, "alice", "bob", "see you at eight");
    steps(&mut c, 60);
    let core = &mut c.node("alice").unwrap().core;
    core.private.skip_days(91);
    core.set_clock(|| crate::entries::now_ms() + 92 * 86_400_000);
    c.restart("alice").unwrap(); // not a day for it yet
    steps(&mut c, 60);
    assert!(matches!(
        states(&c, "alice", "bob")[0],
        PrivateState::Sending(_)
    ));
    let core = &mut c.node("alice").unwrap().core;
    core.enable_events();
    core.private.skip_days(92);
    core.set_clock(|| crate::entries::now_ms() + 93 * 86_400_000);
    steps(&mut c, 3);
    assert!(matches!(
        states(&c, "alice", "bob")[0],
        PrivateState::NotSent(_)
    ));
    assert!(hears(&mut c, "alice"));
    assert_eq!(texts(&c, "alice", "bob"), ["see you at eight"]);
    c.host.set_mail_limits(MailLimits::default());
    let id = letters(&c, "alice", "bob")[0];
    let core = &mut c.node("alice").unwrap().core;
    core.private_retry_letter(&id).unwrap();
    c.run_until(6000, |c| texts(c, "bob", "alice") == ["see you at eight"])
        .unwrap();
    assert_eq!(states(&c, "alice", "bob"), [PrivateState::Sent]);
}

/// The same, and she deletes it or takes it back instead. Nobody misses it.
#[test]
fn what_nobody_took_can_still_be_deleted() {
    for back in [false, true] {
        let (_d, mut c) = pack(248);
        c.host.set_mail_limits(NONE);
        say(&mut c, "alice", "bob", "see you at eight");
        steps(&mut c, 60);
        let core = &mut c.node("alice").unwrap().core;
        core.private.skip_days(92);
        core.set_clock(|| crate::entries::now_ms() + 93 * 86_400_000);
        core.private.day_is_over();
        steps(&mut c, 3);
        assert!(matches!(
            states(&c, "alice", "bob")[0],
            PrivateState::NotSent(_)
        ));
        let id = letters(&c, "alice", "bob")[0];
        if back {
            let talk = c.nodes["alice"]
                .core
                .private_with(&c.identity("bob").unwrap());
            write(&mut c, "alice", &talk, Content::Delete { target: id });
        } else {
            assert_eq!(forget(&mut c, "alice", &id), Forgotten::NeverSent);
        }
        steps(&mut c, 5);
        assert!(!on_disk(&c, "alice", "see you"));
        c.host.set_mail_limits(MailLimits::default());
        say(&mut c, "alice", "bob", "hello");
        c.run_until(6000, |c| c.nodes["alice"].core.private_all_done())
            .unwrap();
        steps(&mut c, 60);
        assert_eq!(texts(&c, "bob", "alice"), ["hello"]);
        let alice = c.identity("alice").unwrap();
        assert_eq!(
            c.nodes["bob"].core.private_view(&alice, ALL_OF_IT).missing,
            0
        );
    }
}

/// A letter from a newer Pooch waited while its device was removed. It is
/// kept with what shows that it waited: that can't be had again later.
#[test]
fn a_letter_from_a_newer_pooch_keeps_its_proof() {
    let (_d, mut c) = pack(249);
    c.go_offline("bob").unwrap();
    let alice = c.identity("alice").unwrap();
    let (old, bob) = (device(&c, "alice2"), device(&c, "bob"));
    let letter = later(&c, alice, &key(&c, "alice2"), 1);
    hand_over(&c, "alice2", bob, letter);
    steps(&mut c, 20);
    let core = &mut c.node("alice").unwrap().core;
    core.remove_device(&old, OnPurpose::default()).unwrap();
    steps(&mut c, 100);
    c.come_back("bob").unwrap();
    steps(&mut c, 300);
    let r = c.nodes["bob"].core.private_unreadable();
    assert_eq!((r.newer, r.unopened), (1, 0));
    for _ in 0..2 {
        let kept = c.nodes["bob"].core.private.newer_ones();
        assert_eq!(kept.len(), 1);
        assert!(kept[0].0 && !kept[0].1.is_empty(), "root and heads");
        c.restart("bob").unwrap();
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
        .private_view(&c.identity("bob").unwrap(), ALL_OF_IT);
    assert_eq!((v.messages[0].more, v.missing), (true, 0));
}

// ---------------------------------------------------------------------
// Copies
// ---------------------------------------------------------------------

/// The server had to let go of copies, because Alice has one more device
/// that is off. Her app hears it and hands them over again. Bob's has no
/// part in it.
#[test]
fn copies_that_had_to_go_come_again() {
    let (_d, mut c) = pack(227);
    c.link_device("alice3", "alice").unwrap();
    c.settle(20_000).unwrap();
    for who in ["alice2", "bob2"] {
        c.go_offline(who).unwrap();
    }
    for n in 0..4 {
        say(&mut c, "alice", "bob", &format!("{n}"));
        say(&mut c, "bob", "carl", &format!("{n}"));
        steps(&mut c, 40);
    }
    c.go_offline("alice3").unwrap();
    c.host.set_mail_limits(MailLimits {
        all_copies: 5 * 4 * SIZES[0],
        ..MailLimits::default()
    });
    say(&mut c, "alice", "bob", "one more");
    steps(&mut c, 40);
    let todo = |c: &MemCommunity, who: &str| c.nodes[who].core.private.describe();
    assert!(!todo(&c, "alice").contains("todo 0"), "one had to go");
    assert!(todo(&c, "bob").contains("todo 0"), "Bob's stay");
    c.host.set_mail_limits(MailLimits::default());
    c.come_back("alice2").unwrap();
    c.come_back("alice3").unwrap();
    c.run_until(4000, |c| {
        texts(c, "alice2", "bob").len() == 5 && texts(c, "alice3", "bob").len() == 5
    })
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
