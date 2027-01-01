//! What screens depend on: nothing that was written disappears, nothing is
//! called sent that isn't, a disk that fails for a moment does no harm, and
//! every state has a name.

use pooch_wire::codec::Enc;

use super::format::give;
use super::kinds::{group, message, shown, write};
use super::lasting::links;
use pooch_wire::body::{Body, DeviceChange};

use super::*;
use crate::member::MemberCore;
use crate::recovery::Recovery;

/// Every mailbox of others is full.
fn no_room() -> MailLimits {
    MailLimits {
        slots: 0,
        ..MailLimits::default()
    }
}

pub(super) fn offline(c: &mut MemCommunity, who: &str) {
    c.cut(who).unwrap();
    c.run_until(2000, |c| *c.nodes[who].core.auth() == AuthState::Offline)
        .unwrap();
}

pub(super) fn view(c: &MemCommunity, who: &str, with: &str) -> bag::PrivateView {
    let with = c.identity(with).unwrap();
    c.nodes[who].core.private_view(&with, ALL_OF_IT)
}

pub(super) fn events(c: &mut MemCommunity, who: &str) -> Vec<CoreEvent> {
    let core = &mut c.node(who).unwrap().core;
    std::iter::from_fn(|| core.next_event()).collect()
}

pub(super) fn change(c: &mut MemCommunity, who: &str, with: &str, what: Content) -> u64 {
    let with = c.identity(with).unwrap();
    let core = &mut c.node(who).unwrap().core;
    let talk = core.private_with(&with);
    core.private_write(&talk, what).unwrap()
}

// ---------------------------------------------------------------------
// Nothing disappears
// ---------------------------------------------------------------------

/// The very first message to somebody, written without a connection, is
/// there after a restart. Also once it is clear that it wasn't sent.
#[test]
fn the_first_message_is_there_after_a_restart() {
    let (_d, mut c) = pack(500);
    let bob = c.identity("bob").unwrap();
    offline(&mut c, "alice");
    say(&mut c, "alice", "bob", "are you there?");
    for failed in [false, true] {
        if failed {
            let core = &mut c.node("owner").unwrap().core;
            core.ban_member(bob, BanWith::default()).unwrap();
            steps(&mut c, 100);
            c.reconnect("alice");
            let not_sent = |c: &MemCommunity| {
                let v = view(c, "alice", "bob");
                matches!(v.unsent[..], [ref u] if matches!(u.state, PrivateState::NotSent(_)))
            };
            c.run_until(3000, not_sent).unwrap();
        }
        c.restart("alice").unwrap();
        let v = view(&c, "alice", "bob");
        assert_eq!((v.unsent.len(), v.people.len()), (1, 2), "{failed}");
        let talks = c.nodes["alice"].core.private_talks();
        assert_eq!(talks.len(), 1);
        assert!(
            talks[0].last.is_some(),
            "it isn't at the bottom of the list"
        );
    }
}

/// Once it is signed it can't be thrown away any more, and the app is told
/// so.
#[test]
fn what_is_signed_cant_be_thrown_away() {
    let (_d, mut c) = pack(501);
    offline(&mut c, "alice");
    say(&mut c, "alice", "bob", "see you at eight");
    let item = view(&c, "alice", "bob").unsent[0].item;
    c.host.set_mail_limits(no_room());
    c.reconnect("alice");
    c.run_until(3000, |c| view(c, "alice", "bob").unsent.is_empty())
        .unwrap();
    let core = &mut c.node("alice").unwrap().core;
    assert!(core.private_discard(item).is_err(), "it is on its way");
    assert!(core.private_discard(99).is_err());
}

/// The deletion that belongs to something that is never sent doesn't show,
/// and nobody can throw it away.
#[test]
fn never_sent_cant_be_undone_by_throwing_away() {
    let (_d, mut c) = pack(502);
    c.host.set_mail_limits(no_room());
    say(&mut c, "alice", "bob", "a stupid idea");
    steps(&mut c, 60);
    offline(&mut c, "alice");
    let id = letters(&c, "alice", "bob")[0];
    let core = &mut c.node("alice").unwrap().core;
    assert_eq!(core.private_forget(&id).unwrap(), Forgotten::NeverSent);
    assert!(view(&c, "alice", "bob").unsent.is_empty());
    for item in 0..10 {
        let core = &mut c.node("alice").unwrap().core;
        assert!(core.private_discard(item).is_err(), "{item}");
    }
    c.host.set_mail_limits(MailLimits::default());
    c.reconnect("alice");
    say(&mut c, "alice", "bob", "a good one");
    c.run_until(6000, |c| texts(c, "bob", "alice") == ["a good one"])
        .unwrap();
    assert_eq!(view(&c, "bob", "alice").missing, 0);
}

/// Bob lost his only device and comes back with his recovery code, before
/// the server had a message to a group for him.
#[test]
fn a_group_message_reaches_somebody_who_recovered() {
    let (_d, mut c, talk) = group(503);
    let bob2 = device(&c, "bob2");
    let core = &mut c.node("bob").unwrap().core;
    core.remove_device(&bob2, OnPurpose::default()).unwrap();
    let code = core.code_to_save().unwrap();
    let ask = MemberCore::code_questions().unwrap();
    let text = code.text();
    let typed = ask.map(|n| (n, text.group(n)));
    core.confirm_code(&typed).unwrap();
    steps(&mut c, 100);
    c.go_offline("bob").unwrap();
    c.host.set_mail_limits(no_room());
    write(&mut c, "alice", &talk, message("see you at eight"));
    steps(&mut c, 60);
    let new = tempfile::tempdir().unwrap();
    let r = Recovery::new(new.path(), c.address().unwrap(), &code).unwrap();
    c.recover_with("new", r, |_| ()).unwrap();
    steps(&mut c, 300);
    c.host.set_mail_limits(MailLimits::default());
    c.run_until(6000, |c| c.nodes["alice"].core.private_all_done())
        .unwrap();
    c.run_until(3000, |c| shown(c, "new", &talk) == ["see you at eight"])
        .unwrap();
    let v = c.nodes["alice"].core.private_view_of(&talk, ALL_OF_IT);
    assert_eq!(v.messages.last().unwrap().state, Some(PrivateState::Sent));
}

/// Bob has only a device that never signed in. Carl has the message, and
/// still it isn't called sent: Bob can't get it yet.
#[test]
fn it_isnt_sent_while_somebody_has_no_device_for_it() {
    let (_d, mut c, talk) = group(528);
    links(&mut c, "bob", 88..89);
    let (id, by) = (c.identity("bob").unwrap(), key(&c, "bob"));
    for (seq, who) in [(950, "bob2"), (951, "bob")] {
        let device = device(&c, who);
        let body = Body::DeviceRemove(DeviceChange { device });
        let store = c.nodes["bob"].core.store();
        let (on, community) = (store.membership().heads(), store.community());
        let now = crate::entries::now_ms();
        let e = crate::entries::entry_on(on, community, &by, id, seq, &body, now);
        c.node("bob").unwrap().core.receive_unanchored(e.bytes());
        steps(&mut c, 100);
    }
    let core = &c.nodes["alice"].core;
    assert_eq!(core.store().membership().devices_of(&id).len(), 1);
    assert_eq!(core.private_view_of(&talk, ALL_OF_IT).not_yet, [id]);
    write(&mut c, "alice", &talk, message("see you at eight"));
    c.run_until(3000, |c| {
        shown(c, "carl", &talk).last().unwrap() == "see you at eight"
    })
    .unwrap();
    steps(&mut c, 200);
    let v = c.nodes["alice"].core.private_view_of(&talk, ALL_OF_IT);
    let state = v.messages.last().unwrap().state.clone();
    let Some(PrivateState::Sending(Some(why))) = state else {
        panic!("{state:?}");
    };
    assert!(why.contains("haven't signed in"), "{why}");
}

// ---------------------------------------------------------------------
// A disk that fails for a moment
// ---------------------------------------------------------------------

pub(super) fn disk(c: &mut MemCommunity, who: &str, works: bool) {
    c.node(who).unwrap().core.private.disk_fails(!works);
}

/// Steps until `who`'s disk has failed a few times. The app goes on after
/// each error, as the real one does.
pub(super) fn trouble(c: &mut MemCommunity, who: &str, n: u32) -> u32 {
    let mut failed = 0;
    for _ in 0..n {
        failed += u32::from(c.step().is_err());
        c.node(who).unwrap();
    }
    failed
}

/// Nothing is confirmed that isn't on the disk: it comes again.
#[test]
fn what_couldnt_be_written_comes_again() {
    let (_d, mut c) = pack(504);
    c.go_offline("bob2").unwrap();
    disk(&mut c, "bob", false);
    say(&mut c, "alice", "bob", "once");
    assert!(trouble(&mut c, "bob", 400) > 0);
    assert_eq!(slots(&c.host_dir).len(), 2, "the server still has it");
    disk(&mut c, "bob", true);
    c.run_until(3000, |c| texts(c, "bob", "alice") == ["once"])
        .unwrap();
    c.restart("bob").unwrap();
    assert_eq!(texts(&c, "bob", "alice"), ["once"]);
}

/// The same on the way out: no number is used twice, nothing comes twice.
#[test]
fn a_failed_write_never_uses_a_number_twice() {
    let (_d, mut c) = pack(505);
    offline(&mut c, "alice");
    say(&mut c, "alice", "bob", "one");
    disk(&mut c, "alice", false);
    c.reconnect("alice");
    assert!(trouble(&mut c, "alice", 400) > 0);
    disk(&mut c, "alice", true);
    say(&mut c, "alice", "bob", "two");
    steps(&mut c, 200);
    c.restart("alice").unwrap();
    say(&mut c, "alice", "bob", "three");
    c.run_until(3000, |c| texts(c, "bob", "alice").len() >= 3)
        .unwrap();
    steps(&mut c, 200);
    for who in ["bob", "bob2"] {
        let v = view(&c, who, "alice");
        assert_eq!(texts(&c, who, "alice"), ["one", "two", "three"]);
        assert!(v.messages.iter().all(|m| !m.twice) && v.missing == 0);
    }
}

/// "It couldn't be saved" means that it isn't there.
#[test]
fn what_couldnt_be_saved_isnt_sent_later() {
    let (_d, mut c) = pack(506);
    offline(&mut c, "alice");
    disk(&mut c, "alice", false);
    let bob = c.identity("bob").unwrap();
    let core = &mut c.node("alice").unwrap().core;
    assert!(core.private_say(&bob, "hello").is_err());
    assert!(core.private_view(&bob, ALL_OF_IT).unsent.is_empty());
    disk(&mut c, "alice", true);
    say(&mut c, "alice", "bob", "hello");
    c.reconnect("alice");
    c.run_until(3000, |c| !texts(c, "bob", "alice").is_empty())
        .unwrap();
    steps(&mut c, 200);
    assert_eq!(texts(&c, "bob", "alice"), ["hello"]);
}

// ---------------------------------------------------------------------
// Deleting
// ---------------------------------------------------------------------

/// Bob sends and takes back, over and over. Each text is gone from Alice's
/// disk at once, and her file isn't written anew for it.
#[test]
fn a_deletion_doesnt_write_everything_anew() {
    let (_d, mut c) = pack(507);
    c.go_offline("alice2").unwrap();
    c.go_offline("bob2").unwrap();
    say(&mut c, "bob", "alice", "a message that stays");
    steps(&mut c, 40);
    let path = c.nodes["alice"].dir.join(bag::FILE);
    let mut len = std::fs::metadata(&path).unwrap().len();
    let mut anew = 0;
    for n in 0..20 {
        say(&mut c, "bob", "alice", &format!("secret number {n}"));
        steps(&mut c, 20);
        let target = *letters(&c, "alice", "bob").last().unwrap();
        assert!(has(&kept(&c, "alice"), b"secret number"), "control");
        change(&mut c, "bob", "alice", Content::Delete { target });
        steps(&mut c, 30);
        for (name, b) in files(&c.nodes["alice"].dir) {
            assert!(!has(&b, b"secret number"), "{n}: {name}");
        }
        assert!(!has(&kept(&c, "alice"), b"secret number"), "{n}");
        let now = std::fs::metadata(&path).unwrap().len();
        anew += u32::from(now < len);
        len = now;
    }
    assert_eq!(anew, 0);
    assert_eq!(texts(&c, "alice", "bob")[0], "a message that stays");
}

// ---------------------------------------------------------------------
// The format
// ---------------------------------------------------------------------

/// Something for one's own other devices: read marks, say. An app from
/// today keeps it and says nothing.
#[test]
fn a_letter_to_oneself_is_kept_and_says_nothing() {
    let (_d, mut c) = pack(508);
    say(&mut c, "alice", "bob", "hi");
    steps(&mut c, 60);
    let mut l = letter(&c, "alice2", ["alice", "alice"], "");
    l.quiet = true;
    l.content = Content::Unknown {
        kind: 40,
        about: None,
        body: vec![1],
    };
    assert_eq!(l.people.len(), 2);
    let me = c.identity("alice").unwrap();
    give(&c, "alice2", l, "alice");
    steps(&mut c, 60);
    let core = &c.nodes["alice"].core;
    assert_eq!(core.private_unreadable(), Unreadable::default());
    assert_eq!(core.private_talks().len(), 1, "it isn't listed");
    assert_eq!(view(&c, "alice", "bob").missing, 0);
    assert_eq!(view(&c, "alice", "alice").people, [me], "but it is here");
}

/// An edit replaces the text. What is behind that stays.
#[test]
fn an_edit_keeps_what_is_behind_the_text() {
    let (_d, mut c) = pack(509);
    let mut e = Enc::new();
    e.array(2).str("look at this").u64(5);
    let mut l = letter(&c, "bob", ["alice", "bob"], "");
    (l.n, l.ts) = (1, 1);
    l.content = Content::Unknown {
        kind: 1,
        about: None,
        body: e.into_bytes(),
    };
    give(&c, "bob", l, "alice");
    steps(&mut c, 40);
    let target = letters(&c, "alice", "bob")[0];
    let mut l = letter(&c, "bob", ["alice", "bob"], "");
    (l.n, l.ts, l.parents) = (2, 2, vec![target]);
    l.content = Content::Edit {
        target,
        text: "look at that".into(),
    };
    give(&c, "bob", l, "alice");
    steps(&mut c, 40);
    assert_eq!(texts(&c, "alice", "bob"), ["look at that"]);
    assert!(view(&c, "alice", "bob").messages[0].more);
}

// ---------------------------------------------------------------------
// States and words
// ---------------------------------------------------------------------

/// "Whoever has it keeps it" isn't all there is to say while a change is
/// still on its way.
#[test]
fn a_waiting_change_is_on_its_way_too() {
    let (_d, mut c) = pack(510);
    say(&mut c, "alice", "bob", "at eight");
    c.run_until(3000, |c| c.nodes["alice"].core.private_all_done())
        .unwrap();
    offline(&mut c, "alice");
    let target = letters(&c, "alice", "bob")[0];
    let text = "at nine".into();
    change(&mut c, "alice", "bob", Content::Edit { target, text });
    let would = c.nodes["alice"].core.private_would_forget(&target);
    assert_eq!(would, Forgotten::OnItsWay { to_others: true });
}

/// Nobody took it in 90 days, and the app was started again. It isn't known
/// any more whether somebody has it, and the app doesn't say that they do.
#[test]
fn given_up_isnt_with_the_others() {
    let (_d, mut c) = pack(511);
    c.host.set_mail_limits(no_room());
    say(&mut c, "alice", "bob", "hello?");
    steps(&mut c, 60);
    let core = &mut c.node("alice").unwrap().core;
    core.private.skip_days(92);
    core.private.day_is_over();
    core.set_clock(|| crate::entries::now_ms() + 93 * 86_400_000);
    steps(&mut c, 3);
    assert!(matches!(
        states(&c, "alice", "bob")[..],
        [PrivateState::NotSent(_)]
    ));
    c.restart("alice").unwrap();
    let id = letters(&c, "alice", "bob")[0];
    let would = c.nodes["alice"].core.private_would_forget(&id);
    assert_eq!(would, Forgotten::NeverSent, "the server never took it");
}

/// Why something waits is true.
#[test]
fn the_reason_for_waiting_is_true() {
    let (_d, mut c) = pack(512);
    let sending = |c: &MemCommunity, who: &str| {
        let v = view(c, "alice", who);
        let unsent = v.unsent.iter().map(|u| u.state.clone());
        let all = unsent.chain(v.messages.iter().filter_map(|m| m.state.clone()));
        let all: Vec<String> = all.map(|s| format!("{s:?}")).collect();
        all.join(", ")
    };
    say(&mut c, "alice", "bob", "one");
    c.step().unwrap();
    assert!(
        !sending(&c, "bob").contains("catching up"),
        "{}",
        sending(&c, "bob")
    );
    steps(&mut c, 60);
    offline(&mut c, "alice");
    say(&mut c, "alice", "bob", "two");
    assert!(sending(&c, "bob").contains("waiting to connect"));
}

/// One damaged record counts once, however often the app is started and
/// however many days pass.
#[test]
fn a_damaged_record_counts_once() {
    let (_d, mut c) = pack(513);
    let core = &mut c.node("alice").unwrap().core;
    core.private.spoil(b"l/junk");
    for _ in 0..3 {
        c.restart("alice").unwrap();
        let core = &mut c.node("alice").unwrap().core;
        core.private.skip_days(1);
        core.private.day_is_over();
        core.set_clock(|| crate::entries::now_ms() + 86_400_000);
        steps(&mut c, 60);
        assert_eq!(c.nodes["alice"].core.private_unreadable().unopened, 1);
    }
}

/// A file of a later version is left alone, in plain words.
#[test]
fn a_file_of_a_later_version_is_left_alone() {
    let (_d, mut c) = pack(514);
    say(&mut c, "bob", "alice", "hi");
    steps(&mut c, 60);
    let core = &mut c.node("alice").unwrap().core;
    core.private.is_of_version(2);
    c.restart("alice").unwrap();
    let was = files(&c.nodes["alice"].dir);
    steps(&mut c, 60);
    let bob = c.identity("bob").unwrap();
    let core = &mut c.node("alice").unwrap().core;
    assert_eq!(core.private_trouble(), Some(PrivateTrouble::Newer));
    let e = core.private_say(&bob, "hello").unwrap_err().to_string();
    assert!(e.contains("newer version of Pooch"), "{e}");
    assert!(core.private_start_anew().is_err(), "nothing is damaged");
    let now = files(&c.nodes["alice"].dir);
    for file in [vault::FILE, vault::KEYS] {
        assert!(now[file] == was[file], "{file}");
    }
}

/// A deletion that arrives from the laptop also brings what the phone had
/// given up on, without its text, so that nobody misses it.
#[test]
fn a_deletion_by_the_laptop_wakes_what_the_phone_gave_up() {
    let (_d, mut c) = pack(515);
    c.host.set_mail_limits(no_room());
    say(&mut c, "alice", "bob", "a stupid idea");
    c.run_until(3000, |c| !texts(c, "alice2", "bob").is_empty())
        .unwrap();
    let core = &mut c.node("alice").unwrap().core;
    core.private.skip_days(92);
    core.private.day_is_over();
    core.set_clock(|| crate::entries::now_ms() + 93 * 86_400_000);
    steps(&mut c, 3);
    c.host.set_mail_limits(MailLimits::default());
    let target = letters(&c, "alice2", "bob")[0];
    change(&mut c, "alice2", "bob", Content::Delete { target });
    c.run_until(6000, |c| {
        let core = &c.nodes["bob"].core;
        core.private.has_letter(&target)
    })
    .unwrap();
    assert_eq!(view(&c, "bob", "alice").missing, 0);
}

// ---------------------------------------------------------------------
// Changes that are on their way
// ---------------------------------------------------------------------

fn later_by_93_days() -> u64 {
    crate::entries::now_ms() + 93 * 86_400_000
}

/// A correction or a deletion that the others don't have yet says so, until
/// they have it, and can be tried again.
#[test]
fn a_change_shows_how_far_it_is() {
    for delete in [false, true] {
        let (_d, mut c) = pack(520);
        say(&mut c, "alice", "bob", "at eight");
        c.run_until(3000, |c| c.nodes["alice"].core.private_all_done())
            .unwrap();
        let target = letters(&c, "alice", "bob")[0];
        let text = "at nine".to_string();
        let what = if delete {
            Content::Delete { target }
        } else {
            Content::Edit { target, text }
        };
        let after = ["at nine", "Deleted"][usize::from(delete)];
        let one = |c: &MemCommunity| {
            let v = view(c, "alice", "bob");
            assert!(v.unsent.is_empty(), "it is no message of its own");
            let m = v.messages[0].clone();
            (m.state, m.change)
        };
        offline(&mut c, "alice");
        change(&mut c, "alice", "bob", what);
        let waits = PrivateState::Sending(Some("waiting to connect"));
        assert_eq!(one(&c), (Some(PrivateState::Sent), Some(waits)));
        assert_eq!(texts(&c, "alice", "bob"), ["at eight"], "not signed yet");
        c.host.set_mail_limits(no_room());
        c.reconnect("alice");
        let signed = |c: &MemCommunity| texts(c, "alice", "bob") == [after];
        c.run_until(3000, signed).unwrap();
        steps(&mut c, 60);
        assert!(matches!(one(&c).1, Some(PrivateState::Sending(Some(_)))));
        let core = &mut c.node("alice").unwrap().core;
        core.private.skip_days(92);
        core.private.day_is_over();
        core.set_clock(later_by_93_days);
        steps(&mut c, 3);
        assert!(matches!(one(&c).1, Some(PrivateState::NotSent(_))));
        assert_eq!(texts(&c, "bob", "alice"), ["at eight"]);
        c.host.set_mail_limits(MailLimits::default());
        let core = &mut c.node("alice").unwrap().core;
        core.private_retry_letter(&target).unwrap();
        c.run_until(6000, |c| texts(c, "bob", "alice") == [after])
            .unwrap();
        steps(&mut c, 100);
        assert_eq!(one(&c), (Some(PrivateState::Sent), None));
    }
}

/// A change that isn't signed yet can be dropped.
#[test]
fn a_waiting_change_can_be_dropped() {
    let (_d, mut c) = pack(521);
    say(&mut c, "alice", "bob", "at eight");
    c.run_until(3000, |c| c.nodes["alice"].core.private_all_done())
        .unwrap();
    offline(&mut c, "alice");
    let target = letters(&c, "alice", "bob")[0];
    let text = "at nine".into();
    change(&mut c, "alice", "bob", Content::Edit { target, text });
    let core = &mut c.node("alice").unwrap().core;
    core.private_drop_change(&target).unwrap();
    assert_eq!(view(&c, "alice", "bob").messages[0].change, None);
    assert!(!has(&kept(&c, "alice"), b"at nine"));
    c.reconnect("alice");
    steps(&mut c, 400);
    assert_eq!(texts(&c, "bob", "alice"), ["at eight"]);
}

/// What a change that waits will say, so that a screen can show it at once.
#[test]
fn a_waiting_change_says_what_it_is() {
    let (_d, mut c) = pack(530);
    say(&mut c, "alice", "bob", "at eight");
    steps(&mut c, 60);
    offline(&mut c, "alice");
    let target = letters(&c, "alice", "bob")[0];
    let text = "at nine".to_string();
    let edit = Content::Edit { target, text };
    change(&mut c, "alice", "bob", edit.clone());
    let v = view(&c, "alice", "bob");
    assert!(v.unsent.is_empty());
    assert_eq!(v.changes.len(), 1);
    assert_eq!(v.changes[0].content, edit);
    c.reconnect("alice");
    steps(&mut c, 200);
    assert!(view(&c, "alice", "bob").changes.is_empty());
}

/// A message that hasn't gone out can still be written differently. It keeps
/// its place, and nobody hears of the first words.
#[test]
fn what_isnt_signed_can_be_rewritten() {
    let (_d, mut c) = pack(531);
    offline(&mut c, "alice");
    let bob = c.identity("bob").unwrap();
    let core = &mut c.node("alice").unwrap().core;
    let one = core.private_say(&bob, "the red one").unwrap();
    core.private_say(&bob, "two").unwrap();
    core.private_rewrite(one, "the blue one").unwrap();
    assert!(core.private_rewrite(one, "  ").is_err());
    assert!(!has(&kept(&c, "alice"), b"the red one"));
    c.restart("alice").unwrap();
    c.reconnect("alice");
    steps(&mut c, 300);
    assert_eq!(texts(&c, "bob", "alice"), ["the blue one", "two"]);
    let core = &mut c.node("alice").unwrap().core;
    let late = core.private_rewrite(one, "the green one").unwrap_err();
    assert!(late.to_string().contains("already gone out"), "{late}");
}

/// Which message something is about: a screen draws that one again.
#[test]
fn a_letter_says_which_message_it_is_about() {
    let (_d, mut c) = pack(532);
    say(&mut c, "alice", "bob", "at eight");
    steps(&mut c, 60);
    let target = letters(&c, "alice", "bob")[0];
    events(&mut c, "bob");
    let text = "at nine".to_string();
    change(&mut c, "alice", "bob", Content::Edit { target, text });
    steps(&mut c, 60);
    let about: Vec<LetterId> = events(&mut c, "bob")
        .iter()
        .filter_map(|e| match e {
            CoreEvent::Private { id, .. } => c.nodes["bob"].core.private_about(id),
            _ => None,
        })
        .collect();
    assert_eq!(about, [target]);
    assert_eq!(c.nodes["bob"].core.private_about(&target), Some(target));
}

/// The app hears under which ID a waiting message goes on.
#[test]
fn signing_is_told() {
    let (_d, mut c) = pack(522);
    offline(&mut c, "alice");
    let bob = c.identity("bob").unwrap();
    let core = &mut c.node("alice").unwrap().core;
    let item = core.private_say(&bob, "hi").unwrap();
    let talk = core.private_with(&bob);
    c.reconnect("alice");
    c.run_until(3000, |c| c.nodes["alice"].core.private_all_sent())
        .unwrap();
    let id = letters(&c, "alice", "bob")[0];
    let told = events(&mut c, "alice");
    let signed = CoreEvent::PrivateSigned { item, talk, id };
    let at = |e: &CoreEvent| told.iter().position(|x| x == e).unwrap();
    assert!(at(&signed) < at(&CoreEvent::PrivateSent(id)));
}

// ---------------------------------------------------------------------
// A conversation as a whole
// ---------------------------------------------------------------------

#[test]
fn a_conversation_comes_in_pages() {
    let (_d, mut c) = pack(523);
    for n in 0..10 {
        say(&mut c, "alice", "bob", &format!("{n}"));
    }
    steps(&mut c, 100);
    let alice = c.identity("alice").unwrap();
    let page = |page: Page| {
        let v = c.nodes["bob"].core.private_view(&alice, page);
        let text = v.messages.iter().map(|m| match &m.shown {
            Shown::Text(t) => t.clone(),
            other => format!("{other:?}"),
        });
        let first = v.messages.first().map(|m| m.id);
        (text.collect::<Vec<_>>().join(""), v.earlier, first)
    };
    let (text, earlier, first) = page(Page::newest(4));
    assert_eq!((&text[..], earlier), ("6789", true));
    let (text, earlier, first) = page(Page::before(first.unwrap(), 4));
    assert_eq!((&text[..], earlier), ("2345", true));
    let (text, earlier, first) = page(Page::before(first.unwrap(), 4));
    assert_eq!((&text[..], earlier), ("01", false));
    assert_eq!(page(Page::before(first.unwrap(), 4)).0, "");
}

/// Who can be written to, asked before anybody types.
#[test]
fn a_screen_knows_whether_writing_is_possible() {
    let (_d, mut c, talk) = group(524);
    let link = c.invite(None).unwrap();
    let carl = c.identity("carl").unwrap();
    c.join("robo", &link, Some(carl)).unwrap();
    c.settle(20_000).unwrap();
    let [alice, bob, robo] = ["alice", "bob", "robo"].map(|p| c.identity(p).unwrap());
    let can = |c: &MemCommunity, who: &str, talk: &Hash| {
        let core = &c.nodes[who].core;
        core.private_can_write(talk)
    };
    let with = |c: &MemCommunity, p| c.nodes["alice"].core.private_with(&p);
    let (pair, agent) = (with(&c, bob), with(&c, robo));
    assert_eq!(can(&c, "alice", &pair), Ok(()), "before anybody wrote");
    assert_eq!(can(&c, "alice", &agent), Err(CantWrite::NotAPerson));
    let core = &mut c.node("owner").unwrap().core;
    core.ban_member(bob, BanWith::default()).unwrap();
    steps(&mut c, 300);
    assert_eq!(can(&c, "alice", &pair), Err(CantWrite::NobodyLeft));
    assert_eq!(can(&c, "alice", &talk), Ok(()), "Carl is there");
    let v = c.nodes["alice"].core.private_view_of(&talk, ALL_OF_IT);
    assert_eq!((v.people.len(), v.gone), (3, vec![bob]));
    assert_eq!(v.not_yet, []);
    let mine = c.nodes["bob"].core.private_with(&alice);
    assert_eq!(can(&c, "bob", &mine), Err(CantWrite::YouAreOut));
}

/// What was lost is said once, and then only what came since.
#[test]
fn what_was_noticed_isnt_said_again() {
    let (_d, mut c) = pack(525);
    let (server, bob) = (c.nodes["bob"].core.server_peer(), peer(&c, "bob"));
    let missed = |c: &mut MemCommunity, count: u64| {
        let tally = Hash([3; 32]);
        let m = MailMsg::Missed { tally, count };
        c.net.inject_raw(server, bob, m.to_frame()).unwrap();
        steps(c, 5);
    };
    missed(&mut c, 2);
    assert_eq!(c.nodes["bob"].core.private_missed(), 2);
    let core = &mut c.node("bob").unwrap().core;
    core.private_noticed(None).unwrap();
    assert_eq!(core.private_missed(), 0);
    c.restart("bob").unwrap();
    steps(&mut c, 200);
    missed(&mut c, 5);
    assert_eq!(c.nodes["bob"].core.private_missed(), 3);
    // And in a conversation.
    let alice = c.identity("alice").unwrap();
    for n in [1, 4] {
        let mut l = letter(&c, "alice", ["alice", "bob"], &format!("{n}"));
        (l.n, l.ts) = (n, n);
        give(&c, "alice", l, "bob");
        steps(&mut c, 40);
    }
    assert_eq!(view(&c, "bob", "alice").missing, 2);
    let core = &mut c.node("bob").unwrap().core;
    let talk = core.private_with(&alice);
    core.private_noticed(Some(&talk)).unwrap();
    assert_eq!(view(&c, "bob", "alice").missing, 0);
    c.restart("bob").unwrap();
    assert_eq!(view(&c, "bob", "alice").missing, 0);
}

/// A letter of a later version shows where it belongs, and nobody takes it
/// for missing. Also in a conversation that this version couldn't have.
#[test]
fn a_letter_of_a_later_version_shows_in_its_place() {
    let (_d, mut c) = pack(526);
    let [alice, bob] = ["alice", "bob"].map(|p| c.identity(p).unwrap());
    let community = c.host.store().community();
    let bob1 = device(&c, "bob");
    let sign = key(&c, "alice");
    let later = |people: &[IdentityId], start: Option<letter::Start>, n: u64| {
        let mut people = people.to_vec();
        people.sort_unstable();
        let mut e = Enc::new();
        e.array(12).str("pooch private letter").u64(2);
        e.hash(&community).hash(&alice).key(&sign.public());
        let talk = conversation(&community, &people, start.as_ref());
        e.hash(&talk).opt(&start, |e, s| s.write(e));
        e.hash_set(&people).u64(n).str("who").str("knows");
        let fields = e.into_bytes();
        let sig = sign.sign(&fields).0;
        let mut e = Enc::new();
        e.array(3).bytes(&fields).bytes(&sig);
        e.opt(&None::<u8>, |_, _| {});
        (talk, e.into_bytes())
    };
    say(&mut c, "alice", "bob", "one");
    steps(&mut c, 60);
    let (pair, bytes) = later(&[alice, bob], None, 2);
    let crowd: Vec<IdentityId> = (40..50).map(|n| Hash([n; 32])).collect();
    let start = letter::Start {
        random: [1; 16],
        from: None,
    };
    let (many, large) = later(&[&crowd[..], &[alice, bob]].concat(), Some(start), 1);
    events(&mut c, "bob");
    for plain in [&bytes, &large] {
        hand_over(&c, "carl", bob1, seal_bytes(&c, "carl", plain, &bob1));
        steps(&mut c, 40);
    }
    let told = events(&mut c, "bob");
    let id = view(&c, "bob", "alice").messages[1].id;
    assert!(told.contains(&CoreEvent::Private { talk: pair, id }));
    let mut l = letter(&c, "alice", ["alice", "bob"], "three");
    let soon = crate::entries::now_ms() + 1000;
    (l.n, l.ts, l.parents) = (3, soon, vec![id]);
    give(&c, "alice", l, "bob");
    steps(&mut c, 40);
    for restart in [false, true] {
        if restart {
            c.restart("bob").unwrap();
        }
        assert_eq!(texts(&c, "bob", "alice"), ["one", "NeedsNewer", "three"]);
        assert_eq!(view(&c, "bob", "alice").missing, 0);
        let core = &c.nodes["bob"].core;
        assert_eq!(core.private_unreadable(), Unreadable::default());
        assert_eq!(core.private_shown(&id), Some(Shown::NeedsNewer));
        let talks = core.private_talks();
        let large = talks.iter().find(|t| t.id == many).unwrap();
        assert!(large.people.len() == 12 && large.last.is_some());
    }
}

/// A record that says how far a message came can't be read any more.
#[test]
fn what_cant_be_told_isnt_called_sent() {
    let (_d, mut c) = pack(527);
    say(&mut c, "alice", "bob", "hi");
    steps(&mut c, 60);
    let id = letters(&c, "alice", "bob")[0];
    let core = &mut c.node("alice").unwrap().core;
    core.private.spoil(&[&b"p/"[..], &id.0].concat());
    c.restart("alice").unwrap();
    assert!(matches!(
        states(&c, "alice", "bob")[..],
        [PrivateState::NotSent(_)]
    ));
    let would = c.nodes["alice"].core.private_would_forget(&id);
    assert_eq!(would, Forgotten::OnItsWay { to_others: true }, "or may be");
}

// ---------------------------------------------------------------------
// Measurements
// ---------------------------------------------------------------------

/// What years of messages cost: `cargo test --release -p pooch-core --lib
/// fifty_thousand -- --ignored --nocapture`.
#[test]
#[ignore = "a measurement"]
fn fifty_thousand_messages() {
    use std::time::Instant;
    const MANY: u64 = 50_000;
    let (_d, mut c) = pack(540);
    let bob = c.identity("bob").unwrap();
    let base = letter(&c, "bob", ["alice", "bob"], "");
    let (by, mut before) = (key(&c, "bob"), Vec::new());
    let mut all = Vec::new();
    for n in 1..=MANY {
        let mut l = base.clone();
        (l.n, l.ts) = (n, 1_700_000_000_000 + n);
        l.content = message(&format!("{n}: {}", "about a hundred characters ".repeat(4)));
        l.parents = std::mem::take(&mut before);
        let s = l.sign(&by, &SALT);
        before = vec![s.id()];
        all.push(s);
    }
    let core = &mut c.node("alice").unwrap().core;
    core.private.take_all(all);
    say(&mut c, "alice", "bob", "the newest");
    steps(&mut c, 60);
    let path = c.nodes["alice"].dir.join(bag::FILE);
    let len = || std::fs::metadata(&path).unwrap().len();
    println!("file {} MB", len() >> 20);
    let t = Instant::now();
    c.restart("alice").unwrap();
    println!("start {:?}", t.elapsed());
    steps(&mut c, 200);
    let core = &c.nodes["alice"].core;
    let t = Instant::now();
    let v = core.private_view(&bob, Page::newest(50));
    println!("newest 50: {:?}", t.elapsed());
    let t = Instant::now();
    assert_eq!(core.private_talks().len(), 1);
    println!("list: {:?}", t.elapsed());
    let target = v.messages.last().unwrap().id;
    let other = v.messages[10].id;
    let core = &mut c.node("alice").unwrap().core;
    let (was, t) = (len(), Instant::now());
    core.private_forget(&other).unwrap();
    println!("delete here: {:?}, {} bytes more", t.elapsed(), len() - was);
    let talk = core.private_with(&bob);
    let (was, t) = (len(), Instant::now());
    core.private_write(&talk, Content::Delete { target })
        .unwrap();
    println!("for all: {:?}, {} bytes more", t.elapsed(), len() - was);
    let copy = tempfile::tempdir().unwrap();
    let whole = copy.path().join("copy");
    std::fs::copy(&path, &whole).unwrap();
    let (mut kv, _) = pooch_store::KvStore::open(&whole).unwrap();
    let t = Instant::now();
    kv.compact().unwrap();
    println!("writing all anew, as before: {:?}", t.elapsed());
}
