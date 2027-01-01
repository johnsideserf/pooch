//! Attacks on the mailbox and accidents that can happen to it, each played
//! through as a whole.

use pooch_wire::body::Body;
use pooch_wire::posted::tree;

use super::desk::{Desk, People, Who};
use super::format::give;
use super::shelf::{BASE, SLOT, Shelf};
use super::*;
use crate::entries::entry_on;
use crate::recovery::Recovery;
use crate::{Core, Out};

const CARL: PublicKey = PublicKey([3; 32]);
const BOB: PublicKey = PublicKey([2; 32]);

fn whose(d: PublicKey) -> IdentityId {
    Hash([d.0[0] % 16; 32])
}

pub(super) fn who(d: PublicKey) -> Who {
    Who {
        peer: PeerId(d.0),
        identity: whose(d),
        device: d,
    }
}

pub(super) fn some_people(all: &[PublicKey]) -> BTreeMap<PublicKey, IdentityId> {
    all.iter().map(|d| (*d, whose(*d))).collect()
}

pub(super) fn were(d: &mut Desk, heads: &[EntryId], before: &[PublicKey], now: &[PublicKey]) {
    let people = People {
        now: some_people(now),
        before: Some(some_people(before)),
        out: BTreeMap::new(),
    };
    d.community_is(heads, people).unwrap();
}

pub(super) fn a_desk(dir: &Path, all: &[PublicKey]) -> Desk {
    let mut d = Desk::open(dir).unwrap();
    were(&mut d, &[Hash([9; 32])], all, all);
    d.all_is_stated();
    d
}

fn piece(n: u32, size: usize) -> Vec<u8> {
    let mut e = vec![7; size];
    e[..4].copy_from_slice(&n.to_be_bytes());
    e
}

fn drop_for(to: PublicKey, n: u32, size: usize) -> MailMsg {
    let envelope = piece(n, size);
    MailMsg::Drop { to, envelope }
}

/// What a frame looks like without what is random or a time in it.
fn blank(bytes: &[u8]) -> String {
    fn item(b: &[u8], at: &mut usize, out: &mut String) {
        let first = b[*at];
        *at += 1;
        let small = first & 31;
        let len = match small {
            0..=23 => 0,
            24 => 1,
            25 => 2,
            26 => 4,
            _ => 8,
        };
        let mut n = u64::from(small);
        if len > 0 {
            n = 0;
            for x in &b[*at..*at + len] {
                n = n << 8 | u64::from(*x);
            }
            *at += len;
        }
        match first >> 5 {
            0 if n > 1_000_000_000 => out.push_str("time "),
            0 => out.push_str(&format!("{n} ")),
            2 | 3 => {
                out.push_str(&format!("<{n}> "));
                *at += n as usize;
            }
            4 => {
                out.push('[');
                (0..n).for_each(|_| item(b, at, out));
                out.push(']');
            }
            5 => (0..2 * n).for_each(|_| item(b, at, out)),
            _ => out.push_str(&format!("s{n} ")),
        }
    }
    let (mut at, mut out) = (1, format!("ch {}: ", bytes[0]));
    while at < bytes.len() {
        item(bytes, &mut at, &mut out);
    }
    out
}

/// Everything that Carl's app is sent while it does what it can to find
/// something out, and Alice and Bob write or don't. In the end the server is
/// started again.
fn carls_recording(write: bool) -> Vec<(u64, String)> {
    let (_d, mut c) = pack(40);
    c.link_device("carl2", "carl").unwrap();
    c.go_offline("bob2").unwrap();
    c.settle(20_000).unwrap();
    steps(&mut c, 200);
    let (carl, server) = (peer(&c, "carl"), c.nodes["carl"].core.server_peer());
    let start = c.net.now();
    c.net.record();
    for n in 0..150u32 {
        if write && n % 3 == 0 {
            let (from, to) = [("alice", "bob"), ("bob", "alice")][n as usize % 2];
            say(&mut c, from, to, &format!("{n}"));
        }
        let collect = MailMsg::Collect.to_frame();
        c.net.inject_raw(carl, server, collect).unwrap();
        if n % 10 == 0 {
            hand_over(&c, "carl", device(&c, "dana"), piece(n, SIZES[0]));
            hand_over(&c, "carl", device(&c, "bob"), piece(n, SIZES[0]));
            hand_over(&c, "carl", device(&c, "carl2"), piece(n, SIZES[0]));
            let receipts = vec![[n as u8; 64]];
            let check = MailMsg::Check { receipts };
            c.net.inject_raw(carl, server, check.to_frame()).unwrap();
        }
        if n == 70 {
            let carl2 = device(&c, "carl2");
            let core = &mut c.node("carl").unwrap().core;
            core.remove_device(&carl2, OnPurpose::default()).unwrap();
        }
        steps(&mut c, 3);
    }
    steps(&mut c, 100);
    let got = c.net.record().into_iter().filter(|r| r.to == carl);
    got.map(|r| (r.tick - start, blank(&r.bytes))).collect()
}

fn same(a: &[(u64, String)], b: &[(u64, String)]) {
    for (x, y) in a.iter().zip(b) {
        assert_eq!(x, y);
    }
    assert_eq!(a.len(), b.len());
}

/// Control: without private messages, two recordings are the same once what
/// is random is blank.
#[test]
fn nothing_random_is_left_in_a_recording() {
    let quiet = carls_recording(false);
    let kinds = ["ch 3: [0 <16>", "ch 3: [3 <32> <64>", "ch 3: [11 "];
    for kind in kinds {
        assert!(quiet.iter().any(|(_, f)| f.starts_with(kind)), "{kind}");
    }
    same(&quiet, &carls_recording(false));
}

#[test]
fn carl_records_the_same_whether_somebody_writes_or_not() {
    same(&carls_recording(false), &carls_recording(true));
}

/// Loose ends in the membership log stand in no frame any more.
#[test]
fn loose_ends_dont_stop_a_mailbox() {
    let dir = tempfile::tempdir().unwrap();
    let all = [CARL, BOB, PublicKey([19; 32])];
    let mut d = a_desk(dir.path(), &all);
    for n in 0..16 {
        d.handle(who(CARL), drop_for(BOB, n, SIZES[0])).unwrap();
    }
    let heads: Vec<Hash> = (0..50u8).map(|n| Hash([n; 32])).collect();
    were(&mut d, &heads, &all, &all);
    were(&mut d, &[Hash([9; 32])], &all, &all[..2]);
    d.drain().unwrap();
    d.handle(who(BOB), MailMsg::Collect).unwrap();
    let out = d.drain().unwrap();
    assert_eq!(out.len(), 17);
    let readable = out
        .iter()
        .filter(|(_, m)| MailMsg::decode(&m.encode()).as_ref() == Ok(m));
    assert_eq!(readable.count(), out.len(), "every frame can be read");
}

/// Envelopes that Bob's app never confirms don't hold up others for good.
#[test]
fn what_is_never_confirmed_holds_up_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let mut d = a_desk(dir.path(), &[CARL, BOB]);
    d.handle(who(BOB), MailMsg::Collect).unwrap();
    for n in 0..40 {
        d.handle(who(CARL), drop_for(BOB, n, SIZES[0])).unwrap();
    }
    // It has confirmed something: it isn't still catching up.
    let ids = vec![Hash([1; 32])];
    d.handle(who(BOB), MailMsg::Got { ids }).unwrap();
    let mut came = BTreeMap::new();
    for _ in 0..5000 {
        d.tick(1).unwrap();
        for (_, m) in d.drain().unwrap() {
            if let MailMsg::Mail { id, .. } = m {
                *came.entry(id).or_insert(0) += 1;
            }
        }
    }
    assert_eq!(came.len(), 40);
    assert!(came.values().all(|n| *n < 10), "{came:?}");
}

/// The whole attack: Carl signs 50 entries on the same old heads and puts
/// his own spare device out in the same moment, while his junk waits.
#[test]
fn carl_cant_stop_bobs_mail() {
    let (_d, mut c) = pack(41);
    c.link_device("carl2", "carl").unwrap();
    c.go_offline("bob2").unwrap();
    c.go_offline("bob").unwrap();
    c.settle(20_000).unwrap();
    let (bob, server) = (device(&c, "bob"), c.nodes["carl"].core.server_peer());
    for n in 0..40 {
        hand_over(&c, "carl", bob, piece(n, SIZES[0]));
    }
    steps(&mut c, 5);
    let (signs, me) = (key(&c, "carl"), c.identity("carl").unwrap());
    let (heads, community) = {
        let s = c.host.store();
        (s.membership().heads(), s.community())
    };
    let carl2 = device(&c, "carl2");
    // His app is modified. Everything it has to say goes over in one tick,
    // with a request for his mail between the entries and the removal.
    let carl = peer(&c, "carl");
    for n in 0..51 {
        let named = Body::ProfileSet(pooch_wire::body::ProfileSet {
            name: format!("Carl {n}"),
            avatar: None,
        });
        let gone = pooch_wire::body::DeviceChange { device: carl2 };
        let body = if n < 50 {
            named
        } else {
            Body::DeviceRemove(gone)
        };
        let now = crate::entries::now_ms();
        let on = heads.clone();
        let e = entry_on(on, community, &signs, me, 900 + n, &body, now);
        c.node("carl").unwrap().core.receive_unanchored(e.bytes());
    }
    let mut held: BTreeMap<Vec<u8>, u64> = BTreeMap::new();
    let (mut handed, mut done) = (false, Vec::new());
    for _ in 0..60 {
        // What his app wants to send now. It keeps the entries back until
        // it was asked for all of them, and sends the removal last.
        let node = c.node("carl").unwrap();
        while let Some(ev) = node.net.poll_event() {
            node.core.handle(ev);
        }
        node.core.on_tick();
        for o in node.core.drain().unwrap() {
            let Out::Send { bytes, .. } = o else { continue };
            match Message::decode(bytes.get(1..).unwrap_or_default()) {
                Ok(Message::Entries { req, entries }) if bytes[0] == CH_SYNC => {
                    held.extend(entries.into_iter().map(|e| (e, req)));
                }
                // "That was all" comes after them.
                Ok(Message::Done { .. }) if bytes[0] == CH_SYNC && !handed => done.push(bytes),
                _ => c.net.inject_raw(carl, server, bytes).unwrap(),
            }
        }
        if held.len() == 51 {
            let mut by: BTreeMap<(bool, u64), Vec<Vec<u8>>> = BTreeMap::new();
            for (e, req) in std::mem::take(&mut held) {
                let kind = pooch_wire::SignedEntry::decode(&e).unwrap().entry().kind;
                let last = kind == pooch_wire::Kind::DEVICE_REMOVE;
                by.entry((last, req)).or_default().push(e);
            }
            assert!(by.len() > 1);
            handed = true;
            for ((_, req), entries) in by {
                let mut f = vec![CH_SYNC];
                f.extend(Message::Entries { req, entries }.encode());
                c.net.inject_raw(carl, server, f).unwrap();
                let ask = MailMsg::Collect.to_frame();
                c.net.inject_raw(carl, server, ask).unwrap();
            }
            for bytes in done.drain(..) {
                c.net.inject_raw(carl, server, bytes).unwrap();
            }
        }
        c.step().unwrap();
    }
    assert!(handed);
    let phones = c.host.store().membership().devices_of(&me);
    assert!(phones.iter().all(|(d, _)| *d != carl2), "it is out");
    say(&mut c, "alice", "bob", "are you there?");
    steps(&mut c, 40);
    c.come_back("bob").unwrap();
    steps(&mut c, 300);
    say(&mut c, "alice", "bob", "hello?");
    c.run_until(3000, |c| {
        texts(c, "bob", "alice") == ["are you there?", "hello?"]
    })
    .unwrap();
}

/// A server that works together with whoever has Bob's phone gives Alice
/// whatever they write, with whatever it can say to it.
#[test]
fn a_removed_device_cant_write_as_if_before() {
    let (_d, mut c) = pack(42);
    // Something waits, so that the statement carries a real root.
    c.go_offline("bob2").unwrap();
    say(&mut c, "alice", "bob", "a real one");
    steps(&mut c, 40);
    let l = letter(&c, "bob", ["alice", "bob"], "send money");
    let (phone, old_key) = (device(&c, "bob2"), key(&c, "bob2"));
    let core = &mut c.node("bob").unwrap().core;
    core.remove_device(&phone, OnPurpose::default()).unwrap();
    steps(&mut c, 100);
    let envelope = seal_for(&c, "carl", &l.sign(&old_key, &SALT), &device(&c, "alice"));
    let server = c.nodes["alice"].core.server_peer();
    let id = hash_blake3(&envelope);
    // Nothing, and a proof from a tree that it makes now.
    let made_now = tree(&[1; 32], &[id]).1.remove(&id);
    for way in [None, made_now] {
        let envelope = envelope.clone();
        let m = MailMsg::Mail { id, way, envelope };
        c.net
            .inject_raw(server, peer(&c, "alice"), m.to_frame())
            .unwrap();
        steps(&mut c, 100);
        assert_eq!(texts(&c, "alice", "bob"), ["a real one"]);
        assert_eq!(c.nodes["alice"].core.private_unreadable().refused, 1);
    }
}

/// What was handed over before the removal still counts, whoever learns of
/// what first, and also if the server is started again in between.
#[test]
fn what_waited_when_the_device_was_removed_counts() {
    for restart in [false, true] {
        let (_d, mut c) = pack(52);
        for who in ["alice", "alice2"] {
            c.go_offline(who).unwrap();
        }
        say(&mut c, "bob2", "alice", "from my phone");
        steps(&mut c, 40);
        let phone = device(&c, "bob2");
        let core = &mut c.node("bob").unwrap().core;
        core.remove_device(&phone, OnPurpose::default()).unwrap();
        steps(&mut c, 100);
        if restart {
            c.restart_host().unwrap();
        }
        c.come_back("alice").unwrap();
        c.run_until(3000, |c| texts(c, "alice", "bob") == ["from my phone"])
            .unwrap();
        // She had the removal before the letter, and a proof for it.
        assert_eq!(c.nodes["alice"].core.private_unreadable().refused, 0);
    }
}

/// The same for the copy that waits for one's own other device, and which
/// is only in the server's memory.
#[test]
fn a_copy_that_waited_when_the_device_was_removed_counts() {
    let (_d, mut c) = pack(59);
    c.link_device("alice3", "alice").unwrap();
    c.settle(20_000).unwrap();
    c.go_offline("alice2").unwrap();
    say(&mut c, "alice", "bob", "from my old laptop");
    steps(&mut c, 40);
    let laptop = device(&c, "alice");
    let core = &mut c.node("alice3").unwrap().core;
    core.remove_device(&laptop, OnPurpose::default()).unwrap();
    steps(&mut c, 100);
    c.come_back("alice2").unwrap();
    c.run_until(3000, |c| {
        texts(c, "alice2", "bob") == ["from my old laptop"]
    })
    .unwrap();
}

/// A large copy that isn't taken costs one point and not its size.
#[test]
fn a_no_is_cheap() {
    let dir = tempfile::tempdir().unwrap();
    let carl2 = PublicKey([19; 32]);
    let mut d = a_desk(dir.path(), &[CARL, carl2, BOB]);
    d.limits.copies = 0;
    d.limits.points = 100;
    for n in 0..40 {
        d.handle(who(CARL), drop_for(carl2, n, SIZES[4])).unwrap();
    }
    d.drain().unwrap();
    d.handle(who(CARL), drop_for(BOB, 99, SIZES[0])).unwrap();
    let out = d.drain().unwrap();
    assert!(matches!(out[..], [(_, MailMsg::Dropped { .. })]), "{out:?}");
}

#[test]
fn asking_again_and_again_costs_the_server_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let carl2 = PublicKey([19; 32]);
    let mut d = a_desk(dir.path(), &[CARL, carl2]);
    d.handle(who(carl2), MailMsg::Collect).unwrap();
    for n in 0..16 {
        d.handle(who(CARL), drop_for(carl2, n, SIZES[4])).unwrap();
    }
    for _ in 0..1000 {
        d.handle(who(carl2), MailMsg::Collect).unwrap();
    }
    let out = d.drain().unwrap();
    let mail = out
        .iter()
        .filter(|(_, m)| matches!(m, MailMsg::Mail { .. }));
    let (mail, all) = (mail.count(), out.len());
    assert_eq!((mail, all), (16, 16 + 1 + 16));
    // And only as many as fit.
    let mut d = a_desk(tempfile::tempdir().unwrap().path(), &[CARL, BOB]);
    d.has_room(PeerId(BOB.0), 6);
    d.handle(who(BOB), MailMsg::Collect).unwrap();
    for n in 0..16 {
        d.handle(who(CARL), drop_for(BOB, n, SIZES[4])).unwrap();
    }
    let mail = |out: Vec<(PeerId, MailMsg)>| {
        let mail = out
            .iter()
            .filter(|(_, m)| matches!(m, MailMsg::Mail { .. }));
        mail.count()
    };
    assert_eq!(mail(d.drain().unwrap()), 3);
    assert_eq!(mail(d.drain().unwrap()), 3, "the rest as there is room");
}

#[test]
fn a_recovery_says_what_was_lost() {
    let (_d, mut c) = pack(43);
    let bob2 = device(&c, "bob2");
    let core = &mut c.node("bob").unwrap().core;
    core.remove_device(&bob2, OnPurpose::default()).unwrap();
    let code = core.code_to_save().unwrap();
    let ask = crate::member::MemberCore::code_questions().unwrap();
    let text = code.text();
    let typed = ask.map(|n| (n, text.group(n)));
    core.confirm_code(&typed).unwrap();
    steps(&mut c, 100);
    c.go_offline("bob").unwrap();
    say(&mut c, "alice", "bob", "one");
    say(&mut c, "alice", "bob", "two");
    steps(&mut c, 60);
    let new = tempfile::tempdir().unwrap();
    let r = Recovery::new(new.path(), c.address().unwrap(), &code).unwrap();
    c.recover_with("new", r, |_| ()).unwrap();
    steps(&mut c, 300);
    assert_eq!(c.nodes["new"].core.private_missed(), 2);
}

/// Whoever still has a device that got everything isn't told of a loss.
#[test]
fn a_removed_phone_is_no_loss_for_the_laptop() {
    let (_d, mut c) = pack(53);
    c.go_offline("bob2").unwrap();
    say(&mut c, "alice", "bob", "hi");
    steps(&mut c, 60);
    let phone = device(&c, "bob2");
    let core = &mut c.node("bob").unwrap().core;
    core.remove_device(&phone, OnPurpose::default()).unwrap();
    steps(&mut c, 300);
    assert!(slots(&c.host_dir).is_empty());
    assert_eq!(c.nodes["bob"].core.private_missed(), 0);
}

#[test]
fn a_ban_taken_back_loses_nothing() {
    let (_d, mut c) = pack(44);
    for who in ["bob", "bob2"] {
        c.go_offline(who).unwrap();
    }
    say(&mut c, "alice", "bob", "one");
    say(&mut c, "alice", "bob", "two");
    steps(&mut c, 60);
    let bob = c.identity("bob").unwrap();
    let core = &mut c.node("owner").unwrap().core;
    core.ban_member(bob, BanWith::default()).unwrap();
    steps(&mut c, 100);
    let core = &mut c.node("owner").unwrap().core;
    core.unban_member(bob).unwrap();
    steps(&mut c, 100);
    c.come_back("bob").unwrap();
    steps(&mut c, 300);
    assert!(texts(&c, "bob", "alice").is_empty(), "not back yet");
    let link = c.invite(None).unwrap();
    c.rejoin("bob", &link).unwrap();
    steps(&mut c, 1000);
    assert_eq!(texts(&c, "bob", "alice"), ["one", "two"]);
}

/// Two that can't be opened, one of them handed over twice.
#[test]
fn what_cant_be_opened_is_counted() {
    let (_d, mut c) = pack(54);
    let bob = device(&c, "bob");
    for n in [1, 2, 1] {
        hand_over(&c, "carl", bob, piece(n, SIZES[0]));
        steps(&mut c, 40);
    }
    c.restart("bob").unwrap();
    steps(&mut c, 100);
    let r = c.nodes["bob"].core.private_unreadable();
    assert_eq!((r.unopened, r.newer), (2, 0));
    assert!(slots(&c.host_dir).is_empty());
}

#[test]
fn a_wrong_clock_deletes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let mut d = a_desk(dir.path(), &[CARL, BOB]);
    d.tick(100).unwrap();
    d.handle(who(CARL), drop_for(BOB, 1, SIZES[0])).unwrap();
    // It is set, and is wrong for a moment, and is set again.
    for date in [20_000, 60_000, 20_000] {
        for _ in 0..80_000 {
            d.tick(date).unwrap();
        }
        assert_eq!(d.shelf().waits(&BOB).count(), 1);
    }
}

/// Hands over a letter as Bob's modified app writes it.
fn bob_writes(c: &MemCommunity, n: u64, parents: Vec<LetterId>, text: &str, to: &[&str]) {
    let mut l = letter(c, "bob", ["alice", "bob"], text);
    l.n = n;
    l.parents = parents;
    for who in to {
        give(c, "bob", l.clone(), who);
    }
}

fn missing(c: &MemCommunity, who: &str, with: &str) -> u64 {
    let with = c.identity(with).unwrap();
    c.nodes[who].core.private_view(&with, ALL_OF_IT).missing
}

fn view(c: &MemCommunity, who: &str, with: &str) -> PrivateView {
    let with = c.identity(with).unwrap();
    c.nodes[who].core.private_view(&with, ALL_OF_IT)
}

#[test]
fn what_one_device_never_got_shows_there() {
    let (_d, mut c) = pack(45);
    say(&mut c, "bob", "alice", "one");
    steps(&mut c, 40);
    let first = letters(&c, "alice", "bob");
    bob_writes(&c, 2, first, "two", &["alice"]); // and not alice2
    steps(&mut c, 40);
    say(&mut c, "alice", "bob", "fine");
    steps(&mut c, 40);
    assert_eq!(missing(&c, "alice", "bob"), 0);
    assert_eq!(texts(&c, "alice2", "bob"), ["one", "fine"]);
    assert_eq!(missing(&c, "alice2", "bob"), 1);
    let v = view(&c, "alice2", "bob");
    let marks: Vec<bool> = v.messages.iter().map(|m| m.after_missing).collect();
    assert_eq!(marks, [false, true]);
}

#[test]
fn two_letters_with_one_number_are_marked() {
    let (_d, mut c) = pack(55);
    bob_writes(&c, 1, Vec::new(), "yes", &["alice"]);
    bob_writes(&c, 1, Vec::new(), "no", &["alice"]);
    bob_writes(&c, 2, Vec::new(), "maybe", &["alice"]);
    steps(&mut c, 40);
    let v = view(&c, "alice", "bob");
    let twice = v.messages.iter().filter(|m| m.twice).count();
    assert_eq!((v.messages.len(), twice, v.missing), (3, 2, 0));
}

/// A device that is new doesn't miss what was written before.
#[test]
fn a_new_device_misses_nothing() {
    let (_d, mut c) = pack(56);
    for n in 0..5 {
        say(&mut c, "bob", "alice", &format!("{n}"));
        steps(&mut c, 20);
    }
    c.link_device("alice3", "alice").unwrap();
    c.settle(20_000).unwrap();
    for n in 5..8 {
        say(&mut c, "bob", "alice", &format!("{n}"));
        steps(&mut c, 40);
    }
    assert_eq!(texts(&c, "alice3", "bob"), ["5", "6", "7"]);
    assert_eq!(missing(&c, "alice3", "bob"), 0);
}

#[test]
fn odd_numbers_make_no_odd_counts() {
    let (_d, mut c) = pack(46);
    for n in [0, 1, u64::MAX] {
        bob_writes(&c, n, Vec::new(), &format!("number {n}"), &["alice"]);
    }
    steps(&mut c, 40);
    assert_eq!(missing(&c, "alice", "bob"), 1000);
    assert_eq!(texts(&c, "alice", "bob").len(), 2, "there is no number 0");
}

#[test]
fn an_agent_cant_write_private_messages() {
    let (_d, mut c) = pack(47);
    let link = c.invite(None).unwrap();
    let carl = c.identity("carl").unwrap();
    c.join("robo", &link, Some(carl)).unwrap();
    c.settle(20_000).unwrap();
    let bob = device(&c, "bob");
    for (n, by) in ["robo", "carl"].into_iter().enumerate() {
        let l =
            letter(&c, "robo", ["robo", "bob"], &format!("buy {n}")).sign(&key(&c, "robo"), &SALT);
        hand_over(&c, by, bob, seal_for(&c, by, &l, &bob));
    }
    steps(&mut c, 40);
    assert!(texts(&c, "bob", "robo").is_empty());
    let r = c.nodes["bob"].core.private_unreadable();
    let what = "the server doesn't take it from the agent, and it isn't forged";
    assert_eq!((r.newer, r.refused), (1, 0), "{what}");
}

#[test]
fn copies_that_dont_fit_use_nothing_up() {
    let (_d, mut c) = pack(48);
    c.host.set_mail_limits(MailLimits {
        copies: 4 * SIZES[0],
        points: 100,
        ..MailLimits::default()
    });
    c.go_offline("alice2").unwrap();
    for n in 0..60 {
        say(&mut c, "alice", "bob", &format!("{n}"));
        steps(&mut c, 160); // as fast as the points come back
    }
    steps(&mut c, 12_000);
    say(&mut c, "alice", "bob", "quick");
    steps(&mut c, 5);
    assert_eq!(states(&c, "alice", "bob").last(), Some(&PrivateState::Sent));
}

#[test]
fn your_own_messages_stay_in_order() {
    let (_d, mut c) = pack(49);
    say(&mut c, "alice", "bob", "first");
    steps(&mut c, 40);
    for n in 1..=30 {
        bob_writes(&c, n, Vec::new(), &format!("{n}"), &["alice", "alice2"]);
    }
    steps(&mut c, 200);
    for text in ["second", "third"] {
        let slow = || crate::entries::now_ms() - 3_600_000;
        say(&mut c, "alice", "bob", text);
        steps(&mut c, 40);
        c.node("alice").unwrap().core.set_clock(slow);
    }
    // Every one of the author's own follows the one before.
    let ids = letters(&c, "alice", "bob");
    let all = texts(&c, "alice", "bob");
    let of = |t: &str| ids[all.iter().position(|x| x == t).unwrap()];
    let core = &c.nodes["alice"].core;
    for (before, after) in [("first", "second"), ("second", "third")] {
        let named = &core.private.letter(&of(after)).parents;
        assert!(named.contains(&of(before)), "{after} names {before}");
    }
}

#[test]
fn a_damaged_slot_stops_nobody() {
    let (_d, mut c) = pack(50);
    c.go_offline("bob").unwrap();
    for n in 0..3 {
        say(&mut c, "alice", "bob", &format!("{n}"));
    }
    steps(&mut c, 40);
    let bob = device(&c, "bob");
    let used = slots(&c.host_dir);
    let (at, _) = used.iter().find(|(_, h)| h[4..36] == bob.0).unwrap();
    let path = c.host_dir.join(shelf::FILE);
    let mut b = std::fs::read(&path).unwrap();
    b[BASE + at * SLOT + 500] ^= 1;
    std::fs::write(&path, &b).unwrap();
    c.come_back("bob").unwrap();
    for _ in 0..300 {
        c.step().unwrap();
    }
    assert_eq!(texts(&c, "bob", "alice").len(), 2);
    assert_eq!(c.nodes["bob"].core.private_missed(), 1);
}

#[test]
fn all_mailboxes_together_have_a_limit_that_nobody_hears_of() {
    let dir = tempfile::tempdir().unwrap();
    let people: Vec<PublicKey> = (1..8).map(|n| PublicKey([n; 32])).collect();
    let second = PublicKey([23; 32]); // of person 7
    let mut d = a_desk(dir.path(), &[&people[..], &[second]].concat());
    d.limits = MailLimits {
        all_slots: 70,
        least: 1,
        each: 100,
        drawn: false,
        ..MailLimits::default()
    };
    let mut takes = |from: PublicKey, to: PublicKey, n: std::ops::Range<u32>| {
        n.filter(|n| {
            d.handle(who(from), drop_for(to, *n, SIZES[0])).unwrap();
            matches!(d.drain().unwrap()[..], [(_, MailMsg::Dropped { .. })])
        })
        .count()
    };
    // Everybody has room for ten, whatever waits for others. The two
    // devices of the last one divide it.
    for (k, to) in people[1..6].iter().enumerate() {
        let n = k as u32 * 100;
        assert_eq!(takes(people[0], *to, n..n + 60), 10);
    }
    assert_eq!(takes(people[0], people[6], 600..660), 5);
    assert_eq!(takes(people[1], second, 700..760), 5);
    assert_eq!(takes(people[1], people[0], 800..860), 10);
    assert_eq!(d.shelf().used(), 70);
}

#[test]
fn on_a_full_disk_the_answer_is_no() {
    let dir = tempfile::tempdir().unwrap();
    let mut d = a_desk(dir.path(), &[CARL, BOB]);
    d.shelf().disk_full = true;
    d.handle(who(CARL), drop_for(BOB, 1, SIZES[0])).unwrap();
    d.tick(1).unwrap();
    let full = NotTaken::Full;
    let out = d.drain().unwrap();
    assert!(matches!(out[..], [(_, MailMsg::NotTaken { why, .. })] if why == full));
}

#[test]
fn the_app_doesnt_believe_that_a_device_is_gone() {
    let (_d, mut c) = pack(51);
    let server = c.nodes["alice"].core.server_peer();
    c.go_offline("bob2").unwrap();
    say(&mut c, "alice", "bob", "hello");
    let outs = c.node("alice").unwrap().core.drain().unwrap();
    let bob2 = device(&c, "bob2");
    let mut lied = 0;
    for o in outs {
        let Out::Send { bytes, .. } = o else { continue };
        match MailMsg::decode(&bytes[1..]) {
            Ok(MailMsg::Drop { to, envelope }) if to == bob2 => {
                // Whoever stands between them says no.
                let (id, why) = (hash_blake3(&envelope), NotTaken::Gone);
                let no = MailMsg::NotTaken { id, why };
                c.net
                    .inject_raw(server, peer(&c, "alice"), no.to_frame())
                    .unwrap();
                lied += 1;
            }
            _ => c.net.inject_raw(peer(&c, "alice"), server, bytes).unwrap(),
        }
    }
    assert_eq!(lied, 1);
    steps(&mut c, 600);
    c.come_back("bob2").unwrap();
    steps(&mut c, 600);
    assert_eq!(texts(&c, "bob2", "alice"), ["hello"]);
}

/// A letter that doesn't count when it comes does once more is known: here
/// the entries that its author had, and Alice hadn't.
#[test]
fn a_judgement_is_taken_back_if_more_is_known() {
    let (_d, mut c) = pack(57);
    let mut l = letter(&c, "bob", ["alice", "bob"], "early");
    // Alice is cut off from the log but not from the mail.
    let core = &mut c.node("carl").unwrap().core;
    core.set_profile("Carl the Great", None).unwrap();
    let head = c.nodes["carl"].core.store().membership().heads();
    l.heads = head;
    let s = l.sign(&key(&c, "bob"), &SALT);
    let envelope = seal_for(&c, "bob", &s, &device(&c, "alice"));
    let id = hash_blake3(&envelope);
    let m = MailMsg::Mail {
        id,
        way: None,
        envelope,
    };
    let server = c.nodes["alice"].core.server_peer();
    c.net
        .inject_raw(server, peer(&c, "alice"), m.to_frame())
        .unwrap();
    steps(&mut c, 2);
    let waits = c.nodes["alice"].core.private_unreadable().waiting;
    assert_eq!((waits, texts(&c, "alice", "bob").len()), (1, 0));
    c.restart("alice").unwrap();
    steps(&mut c, 200);
    assert_eq!(texts(&c, "alice", "bob"), ["early"]);
}

/// One record that makes no sense doesn't keep the others from opening.
#[test]
fn a_damaged_record_costs_only_itself() {
    let (_d, mut c) = pack(58);
    say(&mut c, "bob", "alice", "hi");
    steps(&mut c, 40);
    c.node("alice").unwrap().core.private.spoil(b"l/junk");
    c.restart("alice").unwrap();
    steps(&mut c, 100);
    assert_eq!(texts(&c, "alice", "bob"), ["hi"]);
    assert_eq!(c.nodes["alice"].core.private_unreadable().unopened, 1);
}

/// The mailbox must not keep the community from starting.
#[test]
fn a_file_that_is_none_is_set_aside() {
    let dir = tempfile::tempdir().unwrap();
    for junk in [vec![1; 30_000], vec![1; 3], Vec::new()] {
        std::fs::write(dir.path().join(shelf::FILE), &junk).unwrap();
        let s = Shelf::open(dir.path()).unwrap();
        assert_eq!(s.damage(), (true, 0));
        let aside = dir.path().join(format!("{}.damaged", shelf::FILE));
        assert_eq!(std::fs::read(aside).unwrap(), junk);
    }
    assert_eq!(Shelf::open(dir.path()).unwrap().damage(), (false, 0));
}
