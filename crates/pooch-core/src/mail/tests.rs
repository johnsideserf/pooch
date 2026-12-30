//! Attacks on the mailbox. Where an attack can also be tried on the direct
//! messages in the logs, it is, and the test says what comes of it there.

#![allow(clippy::unwrap_used)]

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use pooch_crypto::{PublicKey, SigningKey, hash_blake3};
use pooch_group::chain::KeyLog;
use pooch_sync::msg::Message;
use pooch_transport::{PeerId, Transport};
use pooch_transport_mem::{Faults, SimRng};
use pooch_wire::{EntryId, Hash, IdentityId, LogId};

use super::letter::{Content, Letter, LetterId, conversation, envelope_info, join, pad};
use super::*;
use crate::control::CH_SYNC;
use crate::devices::OnPurpose;
use crate::group::Kill;
use crate::member::{AuthState, CoreEvent};
use crate::memnet::MemCommunity;
use crate::moderation::BanWith;
use crate::send::Draft;

mod format;

const DEVICES: [&str; 4] = ["alice", "alice2", "bob", "bob2"];

/// Alice and Bob with two devices each, and people who have nothing to do
/// with it.
fn pack(seed: u64) -> (tempfile::TempDir, MemCommunity) {
    let dir = tempfile::tempdir().unwrap();
    let mut c = MemCommunity::new(dir.path(), "pack", seed).unwrap();
    let link = c.invite(None).unwrap();
    for who in ["alice", "bob", "carl", "dana"] {
        c.join(who, &link, None).unwrap();
    }
    c.link_device("alice2", "alice").unwrap();
    c.link_device("bob2", "bob").unwrap();
    c.settle(20_000).unwrap();
    for n in c.nodes.values_mut() {
        n.core.enable_events();
    }
    (dir, c)
}

fn say(c: &mut MemCommunity, from: &str, to: &str, text: &str) {
    let to = c.identity(to).unwrap();
    let core = &mut c.node(from).unwrap().core;
    core.private_say(&to, text).unwrap();
}

fn steps(c: &mut MemCommunity, n: u32) {
    for _ in 0..n {
        c.step().unwrap();
    }
}

fn texts(c: &MemCommunity, who: &str, with: &str) -> Vec<String> {
    let with = c.identity(with).unwrap();
    let view = c.nodes[who].core.private_view(&with);
    let said = view.messages.into_iter().map(|m| match m.shown {
        Shown::Text(t) => t,
        other => format!("{other:?}"),
    });
    said.collect()
}

fn states(c: &MemCommunity, who: &str, with: &str) -> Vec<PrivateState> {
    let with = c.identity(with).unwrap();
    let view = c.nodes[who].core.private_view(&with);
    let signed = view.messages.into_iter().filter_map(|m| m.state);
    signed
        .chain(view.unsent.into_iter().map(|u| u.state))
        .collect()
}

fn device(c: &MemCommunity, who: &str) -> PublicKey {
    c.nodes[who].core.profile().device.public()
}

fn peer(c: &MemCommunity, who: &str) -> PeerId {
    c.nodes[who].net.local_peer()
}

fn letters(c: &MemCommunity, who: &str, with: &str) -> Vec<LetterId> {
    let with = c.identity(with).unwrap();
    let view = c.nodes[who].core.private_view(&with);
    view.messages.into_iter().map(|m| m.id).collect()
}

fn draft(text: &str) -> Draft {
    Draft::Message {
        text: text.into(),
        reply_to: None,
        mentions: Vec::new(),
    }
}

/// A direct message as they are in the logs.
fn open_log_dm(c: &mut MemCommunity) -> LogId {
    let bob = c.identity("bob").unwrap();
    let (dm, _) = c.node("alice").unwrap().core.open_dm(&[bob]).unwrap();
    c.settle(20_000).unwrap();
    for who in DEVICES {
        c.wait_can_post(who, &dm, 20_000).unwrap();
    }
    c.settle(20_000).unwrap();
    dm
}

fn has(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}

/// Whether `id` is in `hay`, as bytes or in letters.
fn names(hay: &[u8], id: &[u8; 32]) -> bool {
    let hex: String = id.iter().map(|b| format!("{b:02x}")).collect();
    has(hay, id) || has(hay, hex.as_bytes()) || has(hay, hex.to_uppercase().as_bytes())
}

/// Every file under `dir`. (Windows lets nobody read the lock.)
fn files(dir: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut out = BTreeMap::new();
    for e in std::fs::read_dir(dir).unwrap() {
        let path = e.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if path.is_dir() {
            for (sub, b) in files(&path) {
                out.insert(format!("{name}/{sub}"), b);
            }
        } else if name != "lock" {
            out.insert(name, std::fs::read(&path).unwrap());
        }
    }
    out
}

/// The slots in use in a mailbox file: number and header.
fn slots(dir: &Path) -> Vec<(usize, Vec<u8>)> {
    let b = std::fs::read(dir.join(shelf::FILE)).unwrap();
    let all = b[8 + 400 * 48..].chunks(92 + 2048).enumerate();
    let used = all.filter(|(_, s)| s[0] == 1);
    used.map(|(n, s)| (n, s[..92].to_vec())).collect()
}

/// How many entries are in every log that `store` has.
fn sizes(store: &pooch_log::CommunityStore) -> (usize, usize, usize, usize) {
    let logs = store.content_logs();
    let content = logs.iter().map(|l| l.id(store.community()));
    let content = content.map(|l| store.entries_in(&l).len()).sum();
    let statements = store.statements().count();
    (store.len(), logs.len(), content, statements)
}

/// Seals `letter` as somebody with a modified app would.
fn seal_for(c: &MemCommunity, as_: &str, letter: &letter::Signed, to: &PublicKey) -> Vec<u8> {
    let core = &c.nodes[as_].core;
    let log = KeyLog::read(core.store());
    let info = envelope_info(&core.store().community(), to);
    let plain = pad(letter.bytes()).unwrap();
    let kp = bag::latest_kp(&log, to).unwrap();
    join(core.groups.engine().seal_to(kp, &info, &plain).unwrap())
}

fn hand_over(c: &MemCommunity, as_: &str, to: PublicKey, envelope: Vec<u8>) {
    let m = MailMsg::Drop { to, envelope };
    let server = c.nodes[as_].core.server_peer();
    c.net
        .inject_raw(peer(c, as_), server, m.to_frame())
        .unwrap();
}

fn letter(c: &MemCommunity, author: &str, people: [&str; 2], text: &str) -> Letter {
    let store = c.nodes[author].core.store();
    Letter {
        community: store.community(),
        talk: Hash::ZERO,
        start: None,
        people: people.iter().map(|p| c.identity(p).unwrap()).collect(),
        author: c.identity(author).unwrap(),
        device: PublicKey([0; 32]),
        n: 1,
        parents: Vec::new(),
        heads: store.membership().heads(),
        devices: Hash::ZERO,
        ts: 1,
        content: Content::Message { text: text.into() },
    }
}

fn key(c: &MemCommunity, who: &str) -> SigningKey {
    c.nodes[who].core.profile().device.duplicate()
}

// ---------------------------------------------------------------------
// It works
// ---------------------------------------------------------------------

#[test]
fn everybody_has_it_once_and_in_order() {
    let (_d, mut c) = pack(1);
    say(&mut c, "alice", "bob", "one");
    steps(&mut c, 30);
    say(&mut c, "bob", "alice", "two");
    steps(&mut c, 30);
    say(&mut c, "alice2", "bob", "three");
    say(&mut c, "alice2", "bob", "four");
    steps(&mut c, 60);
    for (who, with) in [
        ("alice", "bob"),
        ("alice2", "bob"),
        ("bob", "alice"),
        ("bob2", "alice"),
    ] {
        assert_eq!(
            texts(&c, who, with),
            ["one", "two", "three", "four"],
            "{who}"
        );
        let with = c.identity(with).unwrap();
        assert_eq!(c.nodes[who].core.private_view(&with).missing, 0);
        assert!(c.nodes[who].core.private_all_done(), "{who}");
    }
    assert_eq!(states(&c, "alice", "bob"), [PrivateState::Sent]);
    assert!(texts(&c, "carl", "alice").is_empty());
    // After a restart it is all there, and nothing comes twice.
    for who in DEVICES {
        c.restart(who).unwrap();
    }
    c.restart_host().unwrap();
    steps(&mut c, 400);
    assert_eq!(texts(&c, "bob2", "alice"), ["one", "two", "three", "four"]);
}

/// An answer comes after its question, whatever the clocks say.
#[test]
fn a_wrong_clock_doesnt_turn_a_conversation_around() {
    let (_d, mut c) = pack(26);
    let slow = || crate::entries::now_ms() - 3_600_000;
    c.node("bob").unwrap().core.set_clock(slow);
    for (from, to, text) in [
        ("alice", "bob", "coming?"),
        ("bob", "alice", "yes"),
        ("alice", "bob", "good"),
    ] {
        say(&mut c, from, to, text);
        steps(&mut c, 40);
    }
    for (who, with) in [("alice", "bob"), ("bob2", "alice")] {
        assert_eq!(texts(&c, who, with), ["coming?", "yes", "good"], "{who}");
    }
}

#[test]
fn a_message_waits_for_whoever_is_away() {
    let (_d, mut c) = pack(2);
    for who in ["bob", "bob2", "alice2"] {
        c.go_offline(who).unwrap();
    }
    say(&mut c, "alice", "bob", "for later");
    steps(&mut c, 40);
    assert_eq!(states(&c, "alice", "bob"), [PrivateState::Sent]);
    c.restart_host().unwrap();
    steps(&mut c, 300);
    for who in ["bob", "bob2", "alice2"] {
        c.come_back(who).unwrap();
    }
    steps(&mut c, 300);
    assert_eq!(texts(&c, "bob", "alice"), ["for later"]);
    assert_eq!(texts(&c, "bob2", "alice"), ["for later"]);
    // The copy for her own computer was only in the server's memory. Her
    // laptop handed it over again.
    assert_eq!(texts(&c, "alice2", "bob"), ["for later"]);
    assert!(slots(&c.host_dir).is_empty());
}

#[test]
fn written_without_a_connection_it_goes_out_later() {
    let (_d, mut c) = pack(3);
    c.cut("alice").unwrap();
    c.run_until(2000, |c| {
        *c.nodes["alice"].core.auth() == AuthState::Offline
    })
    .unwrap();
    say(&mut c, "alice", "bob", "from the train");
    assert!(matches!(
        states(&c, "alice", "bob")[..],
        [PrivateState::Sending(_)]
    ));
    c.restart("alice").unwrap();
    steps(&mut c, 50);
    c.reconnect("alice");
    c.run_until(3000, |c| texts(c, "bob2", "alice") == ["from the train"])
        .unwrap();
}

// ---------------------------------------------------------------------
// Other members
// ---------------------------------------------------------------------

/// What Carl gets while Alice writes to Bob, his folder, and what the
/// server answers when his app asks for `ids` by name.
fn carl_looks(
    c: &mut MemCommunity,
    ids: &[Hash],
    write: impl Fn(&mut MemCommunity),
) -> Vec<Vec<u8>> {
    c.net.record();
    write(c);
    let carl = peer(c, "carl");
    let server = c.nodes["carl"].core.server_peer();
    let ask = |c: &MemCommunity, ch: u8, m: Vec<u8>| {
        let mut f = vec![ch];
        f.extend_from_slice(&m);
        c.net.inject_raw(carl, server, f).unwrap();
    };
    for ids in ids.chunks(50) {
        let want = Message::Want {
            req: 77,
            ids: ids.to_vec(),
            have: Vec::new(),
            max_entries: 64,
        };
        ask(c, CH_SYNC, want.encode());
        let got = MailMsg::Got { ids: ids.to_vec() };
        ask(c, CH_MAIL, got.encode());
    }
    ask(c, CH_MAIL, MailMsg::Collect.encode());
    steps(c, 200);
    let to_carl = c.net.record().into_iter().filter(|r| r.to == carl);
    let mut all: Vec<Vec<u8>> = to_carl.map(|r| r.bytes).collect();
    all.extend(files(&c.nodes["carl"].dir).into_values());
    all
}

#[test]
fn carl_finds_no_trace_of_a_dm() {
    let (_d, mut c) = pack(4);
    let community = c.host.store().community();
    let people = ["alice", "bob"].map(|p| c.identity(p).unwrap());
    let talk = conversation(&community, &people, None);
    // Bob's phone is away, so something waits for it as well.
    c.go_offline("bob2").unwrap();
    steps(&mut c, 50);
    let before = sizes(c.nodes["carl"].core.store());
    let at_host = sizes(c.host.store());
    say(&mut c, "alice", "bob", "a first one");
    steps(&mut c, 50);
    let mut ids = vec![talk, letters(&c, "alice", "bob")[0]];
    // Say he even learned what waits for Bob's phone.
    ids.extend(
        slots(&c.host_dir)
            .iter()
            .map(|(_, h)| Hash(h[36..68].try_into().unwrap())),
    );
    assert_eq!(ids.len(), 3);
    let got = carl_looks(&mut c, &ids, |c| {
        for n in 0..50 {
            say(c, "alice", "bob", &format!("secret {n}"));
            steps(c, 7);
        }
    });
    let mut look_for: Vec<Hash> = letters(&c, "alice", "bob");
    look_for.push(talk);
    assert_eq!(look_for.len(), 52);
    for b in &got {
        assert!(!has(b, b"secret "));
        for id in &look_for {
            // The server repeats an ID that it was asked for, to say that
            // it has no such entry.
            let asked = ids.contains(id) && b.len() < 200;
            assert!(asked || !names(b, &id.0));
        }
    }
    // Nothing at all is different for him, nor in the server's logs.
    assert_eq!(sizes(c.nodes["carl"].core.store()), before);
    assert_eq!(sizes(c.host.store()), at_host);
    // And Bob's phone still gets everything.
    c.come_back("bob2").unwrap();
    c.run_until(3000, |c| texts(c, "bob2", "alice").len() == 51)
        .unwrap();
}

/// The same attack today: Carl has the conversation, both names in it, and
/// every message with its author and the time.
#[test]
fn today_carl_has_it_all() {
    let (_d, mut c) = pack(5);
    let before = sizes(c.nodes["carl"].core.store());
    let dm = open_log_dm(&mut c);
    let got = carl_looks(&mut c, &[], |c| {
        for n in 0..5 {
            let core = &mut c.node("alice").unwrap().core;
            core.queue(dm, draft(&format!("secret {n}"))).unwrap();
            steps(c, 20);
        }
    });
    assert!(got.iter().any(|b| names(b, &dm.0)));
    assert_ne!(sizes(c.nodes["carl"].core.store()), before);
    let carl = &c.nodes["carl"].core;
    let there = carl.store().entries_in(&dm);
    assert_eq!(there.len(), 5);
    let alice = c.identity("alice").unwrap();
    assert!(
        there
            .iter()
            .all(|e| e.entry().author == alice && e.entry().ts > 0)
    );
    let people = &carl.state().dms[&dm];
    assert!(people.contains(&alice) && people.contains(&c.identity("bob").unwrap()));
}

/// The numbers of what `who`'s device signed in the logs.
fn numbers(c: &MemCommunity, who: &str, log: LogId) -> Vec<u64> {
    let device = device(c, who);
    let all = c.nodes["carl"].core.store().entries_in(&log).iter();
    let own = all.filter(|e| e.entry().device == device);
    own.map(|e| e.entry().seq).collect()
}

/// A gap in the numbers of what Alice writes in public would say how many
/// direct messages lie between.
#[test]
fn no_gap_in_the_counter() {
    let (_d, mut c) = pack(6);
    let state = c.host.store().membership().state();
    let general = *state
        .channels
        .iter()
        .find(|(_, ch)| ch.name == "general")
        .unwrap()
        .0;
    let public = |c: &mut MemCommunity, text: &str| {
        let core = &mut c.node("alice").unwrap().core;
        core.queue(general, draft(text)).unwrap();
        steps(c, 60);
    };
    public(&mut c, "hello");
    for n in 0..50 {
        say(&mut c, "alice", "bob", &format!("{n}"));
    }
    steps(&mut c, 300);
    assert_eq!(texts(&c, "bob", "alice").len(), 50);
    public(&mut c, "hello again");
    let n = numbers(&c, "alice", general);
    assert_eq!(n[1], n[0] + 1);
}

// ---------------------------------------------------------------------
// The server's disk
// ---------------------------------------------------------------------

/// What `from` writing to Bob changes in the server's folder while he is
/// away: which files, and what the used slots say.
fn left_on_disk(c: &mut MemCommunity, from: &str) -> (BTreeSet<String>, Vec<u8>) {
    let before = files(&c.host_dir);
    say(c, from, "bob", "psst");
    steps(c, 60);
    let after = files(&c.host_dir);
    let changed = after.iter().filter(|(n, b)| before.get(*n) != Some(*b));
    (
        changed.map(|(n, _)| n.clone()).collect(),
        after[shelf::FILE].clone(),
    )
}

#[test]
fn a_stolen_server_names_no_sender() {
    let (_d, mut c) = pack(7);
    for who in ["alice2", "bob", "bob2"] {
        c.go_offline(who).unwrap();
    }
    steps(&mut c, 3000); // nothing else is under way
    let only: BTreeSet<String> = [shelf::FILE.to_string()].into();
    let (changed, _) = left_on_disk(&mut c, "alice");
    // Everything else in the folder is what it was.
    assert_eq!(changed, only);
    let first = slots(&c.host_dir);
    assert_eq!(
        first.len(),
        2,
        "one for each of Bob's devices, none for her own"
    );
    let (changed, file) = left_on_disk(&mut c, "carl");
    assert_eq!(changed, only);
    let community = c.host.store().community();
    for who in ["alice", "alice2", "carl"] {
        let id = c.identity(who).unwrap();
        let talk = conversation(&community, &[id, c.identity("bob").unwrap()], None);
        for x in [id.0, device(&c, who).0, peer(&c, who).0, talk.0] {
            assert!(!names(&file, &x), "{who}");
        }
    }
    assert!(names(&file, &device(&c, "bob").0), "what it does say");
    // Between hers and his nothing differs but the envelope's own hash, the
    // checksum and the place.
    let mut say: Vec<Vec<u8>> = Vec::new();
    for (_, mut h) in slots(&c.host_dir) {
        h[36..68].fill(0);
        h[76..92].fill(0);
        say.push(h);
    }
    say.sort();
    assert_eq!(say.len(), 4);
    assert_eq!((&say[0], &say[2]), (&say[1], &say[3]));
}

#[test]
fn today_a_stolen_server_names_the_sender() {
    let (_d, mut c) = pack(8);
    let dm = open_log_dm(&mut c);
    let core = &mut c.node("alice").unwrap().core;
    core.queue(dm, draft("psst")).unwrap();
    c.settle(3000).unwrap();
    c.restart_host().unwrap(); // all that is left is the disk
    let e = &c.host.store().entries_in(&dm)[0];
    assert_eq!(e.entry().author, c.identity("alice").unwrap());
    assert!(e.entry().ts > 1_700_000_000_000, "to the millisecond");
    let state = c.host.store().membership().state();
    assert!(state.dms[&dm].contains(&c.identity("bob").unwrap()));
}

#[test]
fn delivered_mail_is_gone() {
    let (_d, mut c) = pack(9);
    c.go_offline("bob").unwrap();
    say(&mut c, "alice", "bob", "short");
    say(&mut c, "alice", "bob", &"long ".repeat(3000));
    steps(&mut c, 60);
    let waiting = std::fs::read(c.host_dir.join(shelf::FILE)).unwrap();
    let used = slots(&c.host_dir);
    assert_eq!(used.len(), 1 + 14);
    let part = |n: usize| &waiting[8 + 400 * 48 + n * 2140 + 92..][..64];
    let parts: Vec<Vec<u8>> = used.iter().map(|(n, _)| part(*n).to_vec()).collect();
    let ids: Vec<[u8; 32]> = used
        .iter()
        .map(|(_, h)| h[36..68].try_into().unwrap())
        .collect();
    c.come_back("bob").unwrap();
    c.run_until(3000, |c| texts(c, "bob", "alice").len() == 2)
        .unwrap();
    steps(&mut c, 20);
    for again in [false, true] {
        if again {
            steps(&mut c, 12_000); // ten minutes
            c.restart_host().unwrap();
        }
        assert!(slots(&c.host_dir).is_empty());
        for (name, b) in files(&c.host_dir) {
            assert!(parts.iter().all(|p| !has(&b, p)), "{name}");
            assert!(ids.iter().all(|id| !names(&b, id)), "{name}");
        }
    }
}

/// Whoever takes the disk tries to pair envelopes by place, size or time.
#[test]
fn order_and_time_arent_kept() {
    let (_d, mut c) = pack(10);
    for who in ["alice2", "bob", "bob2"] {
        c.go_offline(who).unwrap();
    }
    let mut order: Vec<usize> = Vec::new();
    let mut seen = BTreeSet::new();
    for n in 0..24 {
        // From one word to a few lines: all look the same.
        say(
            &mut c,
            if n % 2 == 0 { "alice" } else { "carl" },
            "bob",
            &"x".repeat(1 + n * 20),
        );
        steps(&mut c, 10);
        for (at, h) in slots(&c.host_dir) {
            assert_eq!(h[2], 1, "one slot");
            if seen.insert(at) {
                order.push(at);
            }
        }
    }
    assert_eq!(order.len(), 48);
    // If places followed the order, neighbours in time would be near each
    // other: on average a third of the file apart if they don't.
    let apart: usize = order.windows(2).map(|w| w[0].abs_diff(w[1])).sum();
    assert!(apart / 47 >= 10, "{order:?}");
    let days: BTreeSet<Vec<u8>> = slots(&c.host_dir)
        .into_iter()
        .map(|(_, h)| h[68..72].to_vec())
        .collect();
    assert!(
        days.len() <= 2,
        "the day (or two at midnight), nothing finer"
    );
}

#[test]
fn the_log_says_nothing() {
    let (_d, mut c) = pack(11);
    let limits = MailLimits {
        points: 6,
        ..MailLimits::default()
    };
    c.host.set_mail_limits(limits);
    while c.host.next_event().is_some() {}
    for n in 0..20 {
        say(&mut c, "alice", "bob", &format!("{n}"));
    }
    steps(&mut c, 100);
    assert!(
        states(&c, "alice", "bob")
            .iter()
            .any(|s| *s != PrivateState::Sent),
        "at the limit"
    );
    assert!(c.host.next_event().is_none());
}

// ---------------------------------------------------------------------
// Who wrote it
// ---------------------------------------------------------------------

#[test]
fn bob_cant_pass_alice_on() {
    let (_d, mut c) = pack(12);
    say(&mut c, "alice", "bob", "between us");
    steps(&mut c, 40);
    let carl = device(&c, "carl");
    // Her letter as it is, sealed for Carl.
    let hers = letter(&c, "alice", ["alice", "bob"], "between us").sign(&key(&c, "alice"));
    let e = seal_for(&c, "bob", &hers, &carl);
    hand_over(&c, "bob", carl, e);
    // One "by Alice" to Carl, signed by Bob's device.
    let fake = letter(&c, "alice", ["alice", "carl"], "I like Bob").sign(&key(&c, "bob"));
    let e = seal_for(&c, "bob", &fake, &carl);
    hand_over(&c, "bob", carl, e);
    // Control: what he may do.
    let own = letter(&c, "bob", ["bob", "carl"], "it's me").sign(&key(&c, "bob"));
    let e = seal_for(&c, "bob", &own, &carl);
    hand_over(&c, "bob", carl, e.clone());
    // A server that hands it to somebody else.
    let id = hash_blake3(&e);
    let at = c.host.store().membership().heads();
    let mail = MailMsg::Mail {
        id,
        at,
        envelope: e,
    };
    let server = c.nodes["dana"].core.server_peer();
    c.net
        .inject_raw(server, peer(&c, "dana"), mail.to_frame())
        .unwrap();
    steps(&mut c, 60);
    assert_eq!(texts(&c, "carl", "bob"), ["it's me"]);
    for (who, with) in [("carl", "alice"), ("dana", "bob"), ("dana", "carl")] {
        assert!(texts(&c, who, with).is_empty(), "{who} {with}");
    }
    let kept = |who: &str| files(&c.nodes[who].dir).remove(bag::FILE).unwrap();
    assert!(!has(&kept("carl"), b"between us"), "he keeps nothing of it");
    assert!(!has(&kept("carl"), b"I like Bob") && !has(&kept("dana"), b"it's me"));
    assert!(has(&kept("carl"), b"it's me"));
    assert!(slots(&c.host_dir).is_empty(), "nobody holds on to them");
}

/// A dishonest server sends an envelope again and again, also after it was
/// confirmed, and changes others.
#[test]
fn replayed_and_changed_envelopes_do_nothing() {
    let (_d, mut c) = pack(13);
    c.go_offline("bob2").unwrap();
    c.net.record();
    say(&mut c, "alice", "bob", "once");
    steps(&mut c, 40);
    let bob = peer(&c, "bob");
    let mail = c
        .net
        .record()
        .into_iter()
        .find(|r| r.to == bob && r.bytes[0] == CH_MAIL);
    let mail = mail.unwrap();
    let MailMsg::Mail { at, envelope, .. } = MailMsg::decode(&mail.bytes[1..]).unwrap() else {
        panic!("not mail");
    };
    for n in 0..20 {
        let mut envelope = envelope.clone();
        if n % 2 == 0 {
            envelope[n * 90] ^= 1;
        }
        let id = Hash([n as u8; 32]); // it can lie about this as well
        let at = at.clone();
        let m = MailMsg::Mail { id, at, envelope };
        c.net.inject_raw(mail.from, bob, m.to_frame()).unwrap();
        steps(&mut c, 3);
    }
    c.restart("bob").unwrap();
    steps(&mut c, 200);
    assert_eq!(texts(&c, "bob", "alice"), ["once"]);
}

// ---------------------------------------------------------------------
// Removed devices, banned people
// ---------------------------------------------------------------------

#[test]
fn a_stolen_phone_gets_nothing_more() {
    let (_d, mut c) = pack(14);
    c.go_offline("bob2").unwrap();
    say(&mut c, "alice", "bob", "before");
    steps(&mut c, 40);
    assert_eq!(slots(&c.host_dir).len(), 1);
    let phone = device(&c, "bob2");
    let old_key = key(&c, "bob2");
    let core = &mut c.node("bob").unwrap().core;
    core.remove_device(&phone, OnPurpose::default()).unwrap();
    steps(&mut c, 60);
    assert!(slots(&c.host_dir).is_empty(), "its mailbox is wiped");
    say(&mut c, "alice", "bob", "after");
    steps(&mut c, 40);
    c.come_back("bob2").unwrap();
    steps(&mut c, 600);
    assert!(texts(&c, "bob2", "alice").is_empty());
    // The thief signs as Bob, and Carl hands it over for him.
    let l = letter(&c, "bob", ["alice", "bob"], "send money").sign(&old_key);
    let alice = device(&c, "alice");
    let e = seal_for(&c, "carl", &l, &alice);
    hand_over(&c, "carl", alice, e);
    steps(&mut c, 60);
    assert_eq!(texts(&c, "alice", "bob"), ["before", "after"]);
}

#[test]
fn a_banned_member_cant_drop() {
    let (_d, mut c) = pack(15);
    for who in ["bob", "bob2"] {
        c.go_offline(who).unwrap();
    }
    say(&mut c, "alice", "bob", "written in time");
    steps(&mut c, 40);
    let alice = c.identity("alice").unwrap();
    let bob = device(&c, "bob");
    let late = letter(&c, "alice", ["alice", "bob"], "too late").sign(&key(&c, "alice"));
    let sealed = seal_for(&c, "carl", &late, &bob);
    let core = &mut c.node("owner").unwrap().core;
    core.ban_member(alice, BanWith::default()).unwrap();
    // Her app hands over what it can before it hears of it, and after.
    c.run_until(200, |c| {
        !c.host.store().membership().state().is_member(&alice)
    })
    .unwrap();
    let server = c.nodes["carl"].core.server_peer();
    let m = MailMsg::Drop {
        to: bob,
        envelope: sealed.clone(),
    };
    let _ = c.net.inject_raw(peer(&c, "alice"), server, m.to_frame());
    // A friend who is still a member does it for her.
    hand_over(&c, "carl", bob, sealed);
    steps(&mut c, 100);
    let says = c.nodes["alice"].core.auth();
    assert_ne!(*says, AuthState::Ready);
    for who in ["bob", "bob2"] {
        c.come_back(who).unwrap();
    }
    steps(&mut c, 400);
    for who in ["bob", "bob2"] {
        assert_eq!(texts(&c, who, "alice"), ["written in time"], "{who}");
    }
}

#[test]
fn writing_to_somebody_who_is_gone_says_so() {
    let (_d, mut c) = pack(16);
    let bob = c.identity("bob").unwrap();
    c.cut("alice").unwrap();
    c.run_until(2000, |c| {
        *c.nodes["alice"].core.auth() == AuthState::Offline
    })
    .unwrap();
    say(&mut c, "alice", "bob", "are you there?");
    let core = &mut c.node("owner").unwrap().core;
    core.ban_member(bob, BanWith::default()).unwrap();
    steps(&mut c, 100);
    c.reconnect("alice");
    c.run_until(3000, |c| {
        matches!(states(c, "alice", "bob")[..], [PrivateState::NotSent(_)])
    })
    .unwrap();
}

// ---------------------------------------------------------------------
// Floods
// ---------------------------------------------------------------------

fn flood(c: &mut MemCommunity, who: &str, to: PublicKey, many: usize) {
    for n in 0..many {
        // It needn't even open.
        let mut e = vec![7; SIZES[0]];
        e[..8].copy_from_slice(&(n as u64).to_be_bytes());
        e[8..40].copy_from_slice(&device(c, who).0);
        hand_over(c, who, to, e);
        c.step().unwrap();
    }
    steps(c, 3);
}

#[test]
fn one_abuser_cant_close_bobs_box() {
    let (_d, mut c) = pack(17);
    let limits = MailLimits {
        slots: 40,
        each: 4,
        ..MailLimits::default()
    };
    c.host.set_mail_limits(limits);
    c.go_offline("bob").unwrap();
    let bob = device(&c, "bob");
    flood(&mut c, "carl", bob, 60);
    assert_eq!(slots(&c.host_dir).len(), 20 + 4);
    say(&mut c, "dana", "bob", "important");
    steps(&mut c, 40);
    assert_eq!(states(&c, "dana", "bob"), [PrivateState::Sent]);
    c.come_back("bob").unwrap();
    c.run_until(3000, |c| texts(c, "bob", "dana") == ["important"])
        .unwrap();
}

/// Many identities together can fill it. Then the others are told that it
/// waits, and it goes out by itself once Bob has been there.
#[test]
fn many_identities_can_close_it_until_bob_is_there() {
    let (_d, mut c) = pack(18);
    let limits = MailLimits {
        slots: 12,
        each: 4,
        ..MailLimits::default()
    };
    c.host.set_mail_limits(limits);
    c.go_offline("bob").unwrap();
    c.go_offline("bob2").unwrap();
    let bob = [device(&c, "bob"), device(&c, "bob2")];
    for b in bob {
        flood(&mut c, "carl", b, 20);
        flood(&mut c, "owner", b, 20);
    }
    say(&mut c, "dana", "bob", "important");
    steps(&mut c, 40);
    assert_eq!(
        states(&c, "dana", "bob"),
        [PrivateState::Sending(
            "too much is waiting for them already"
        )]
    );
    c.come_back("bob").unwrap();
    c.run_until(3000, |c| texts(c, "bob", "dana") == ["important"])
        .unwrap();
    assert_eq!(states(&c, "dana", "bob"), [PrivateState::Sent]);
}

/// Whoever hands over pays, however many devices they have, and nobody
/// else does.
#[test]
fn the_sender_pays() {
    let (_d, mut c) = pack(19);
    let limits = MailLimits {
        points: 20,
        ..MailLimits::default()
    };
    c.host.set_mail_limits(limits);
    c.go_offline("bob").unwrap();
    let bob = device(&c, "bob");
    flood(&mut c, "alice", bob, 40);
    let one = slots(&c.host_dir).len();
    assert!((10..=13).contains(&one), "a device has half: {one}");
    flood(&mut c, "alice2", bob, 40);
    let both = slots(&c.host_dir).len();
    assert!((20..=26).contains(&both), "a person: {both}");
    flood(&mut c, "dana", bob, 5);
    assert_eq!(slots(&c.host_dir).len(), both + 5);
}

// ---------------------------------------------------------------------
// Nothing lost, nothing twice
// ---------------------------------------------------------------------

const DAY_S: u64 = 86_400;
static AFTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn later() -> u64 {
    crate::entries::now_secs() + AFTER.load(std::sync::atomic::Ordering::Relaxed)
}

#[test]
fn after_ninety_days_it_is_gone_and_bob_is_told() {
    let (_d, mut c) = pack(20);
    c.go_offline("bob").unwrap();
    for n in 0..3 {
        say(&mut c, "alice", "bob", &format!("{n}"));
    }
    steps(&mut c, 60);
    let wait = |days: u64| AFTER.store(days * DAY_S, std::sync::atomic::Ordering::Relaxed);
    for (days, left) in [(90, 3), (91, 0)] {
        wait(days);
        c.restart_host().unwrap(); // it looks then, and once an hour
        c.host.set_clock(later);
        steps(&mut c, 300);
        assert_eq!(slots(&c.host_dir).len(), left, "after {days} days");
    }
    say(&mut c, "alice", "bob", "still me");
    steps(&mut c, 40);
    c.come_back("bob").unwrap();
    c.node("bob").unwrap().core.enable_events();
    c.run_until(3000, |c| c.nodes["bob"].core.private_missed() == 3)
        .unwrap();
    steps(&mut c, 300);
    assert_eq!(texts(&c, "bob", "alice"), ["still me"]);
    // Told once, and it stays after a restart.
    let mut told = Vec::new();
    while let Some(e) = c.node("bob").unwrap().core.next_event() {
        if let CoreEvent::PrivateMissed(n) = e {
            told.push(n);
        }
    }
    assert_eq!(told, [3]);
    c.restart("bob").unwrap();
    steps(&mut c, 300);
    assert_eq!(c.nodes["bob"].core.private_missed(), 3);
}

/// The server says it twice because it never heard that Bob knows.
#[test]
fn what_was_missed_counts_once() {
    let (_d, mut c) = pack(24);
    let (server, bob) = (c.nodes["bob"].core.server_peer(), peer(&c, "bob"));
    let tally = Hash([3; 32]);
    for (count, then) in [(2, 2), (2, 2), (5, 5)] {
        let m = MailMsg::Missed { tally, count };
        c.net.inject_raw(server, bob, m.to_frame()).unwrap();
        steps(&mut c, 5);
        c.restart("bob").unwrap();
        steps(&mut c, 200);
        assert_eq!(c.nodes["bob"].core.private_missed(), then);
    }
}

/// The server's disk is put back to what it was before: what came since is
/// gone there, and comes again.
#[test]
fn a_server_put_back_from_a_backup_loses_nothing() {
    let (_d, mut c) = pack(21);
    c.go_offline("bob").unwrap();
    say(&mut c, "alice", "bob", "one");
    steps(&mut c, 60);
    let backup = files(&c.host_dir);
    say(&mut c, "alice", "bob", "two");
    say(&mut c, "dana", "bob", "three");
    steps(&mut c, 60);
    assert_eq!(
        states(&c, "alice", "bob"),
        [PrivateState::Sent, PrivateState::Sent]
    );
    c.host.release_lock();
    for (name, b) in &backup {
        std::fs::write(c.host_dir.join(name), b).unwrap();
    }
    c.restart_host().unwrap();
    assert_eq!(slots(&c.host_dir).len(), 1);
    c.run_until(6000, |c| slots(&c.host_dir).len() == 3)
        .unwrap();
    c.come_back("bob").unwrap();
    c.run_until(3000, |c| {
        texts(c, "bob", "alice") == ["one", "two"] && texts(c, "bob", "dana") == ["three"]
    })
    .unwrap();
    steps(&mut c, 300);
    assert_eq!(
        texts(&c, "bob2", "alice"),
        ["one", "two"],
        "it had them already"
    );
}

/// Everything at once: frames are lost, doubled and late, apps and server
/// stop at any step, also between saving and saying so. In the end every
/// device has every message once, and what one device wrote in its order.
#[test]
fn nothing_lost_nothing_twice() {
    let cases = std::env::var("PROPTEST_CASES").ok();
    let cases = cases.and_then(|v| v.parse::<u32>().ok()).unwrap_or(40);
    let seeds: Vec<u64> = match std::env::var("POOCH_MAIL_SEED") {
        Ok(s) => vec![s.parse().unwrap()],
        Err(_) => {
            let mut rng = SimRng::new(0x4A11);
            (0..cases.div_ceil(10).max(1))
                .map(|_| rng.next_u64())
                .collect()
        }
    };
    for seed in seeds {
        random_run(seed);
    }
}

fn step_or_crash(c: &mut MemCommunity, seed: u64) {
    if let Err(e) = c.step() {
        assert_eq!(e.code(), "test.crash", "seed {seed}: {e}");
        let armed = |n: &crate::memnet::MemNode| n.core.groups().kill_armed();
        let fired: Vec<String> = c
            .nodes
            .iter()
            .filter(|(_, n)| !armed(n))
            .map(|(k, _)| k.clone())
            .collect();
        for who in fired {
            c.restart(&who).unwrap();
        }
    }
}

fn random_run(seed: u64) {
    let mut rng = SimRng::new(seed);
    let (_d, mut c) = pack(seed);
    // Losing one frame of a sign-in ends it, which no real connection does.
    // Those are lost by cutting the connection.
    c.net.set_faults_for(Some(CH_MAIL));
    let mut wrote: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    for n in 0..60 {
        let who = DEVICES[rng.index(4)];
        let other = if who.starts_with("alice") {
            "bob"
        } else {
            "alice"
        };
        match rng.below(12) {
            0..=4 => {
                let text = format!("{who} {n}");
                let to = c.identity(other).unwrap();
                let core = &mut c.node(who).unwrap().core;
                match core.private_say(&to, &text) {
                    Ok(_) => {}
                    Err(e) if e.code() == "test.crash" => c.restart(who).unwrap(),
                    Err(e) => panic!("seed {seed}: {e}"),
                }
                wrote.entry(who).or_default().push(text);
            }
            5 if c.is_cut(who) => c.reconnect(who),
            5 => c.cut(who).unwrap(),
            6 => c.restart(who).unwrap(),
            7 => c.restart_host().unwrap(),
            8 | 9 => {
                let all = [Kill::BeforeDrop, Kill::BeforeMailKept, Kill::BeforeGot];
                let k = all[rng.index(3)];
                c.node(who).unwrap().core.groups_mut().kill_at(Some(k));
            }
            _ => c.net.set_faults(Faults {
                drop_per_mille: rng.range(0, 500) as u32,
                dup_per_mille: rng.range(0, 300) as u32,
                min_delay: 1,
                max_delay: rng.range(1, 12),
            }),
        }
        for _ in 0..rng.range(1, 40) {
            step_or_crash(&mut c, seed);
        }
    }
    c.net.set_faults(Faults::NONE);
    // If the word that a copy was fetched got lost, its sender keeps the
    // copy until the server starts again. That does no harm.
    c.restart_host().unwrap();
    for who in DEVICES {
        c.reconnect(who);
        c.node(who).unwrap().core.groups_mut().kill_at(None);
    }
    c.run_until(9000, |c| {
        DEVICES.iter().all(|w| c.nodes[*w].core.private_all_done())
    })
    .unwrap_or_else(|e| {
        for w in DEVICES {
            let core = &c.nodes[w].core;
            let says = core.private.describe();
            eprintln!("{w}: {:?} synced {} {says}", core.auth(), core.synced());
        }
        panic!("seed {seed}: {e}")
    });
    steps(&mut c, 400);
    let first = texts(&c, "alice", "bob");
    for who in DEVICES {
        let other = if who.starts_with("alice") {
            "bob"
        } else {
            "alice"
        };
        let got = texts(&c, who, other);
        for (author, all) in &wrote {
            let of = format!("{author} ");
            let theirs: Vec<_> = got.iter().filter(|t| t.starts_with(&of)).cloned().collect();
            assert_eq!(theirs, *all, "seed {seed}: {author} at {who}");
        }
        assert_eq!(got, first, "seed {seed}: the same order at {who}");
    }
    assert!(slots(&c.host_dir).is_empty(), "seed {seed}");
}

/// The server says that it has something only once it is on the disk.
#[test]
fn it_is_written_before_it_is_confirmed() {
    let dir = tempfile::tempdir().unwrap();
    let mut d = desk::Desk::open(dir.path()).unwrap();
    let (alice, bob) = (PublicKey([1; 32]), PublicKey([2; 32]));
    let who = desk::Who {
        peer: PeerId([1; 32]),
        identity: Hash([1; 32]),
        device: alice,
    };
    let people: BTreeMap<PublicKey, IdentityId> =
        [(alice, Hash([1; 32])), (bob, Hash([2; 32]))].into();
    d.community_is(vec![Hash([9; 32]) as EntryId], &people, people.clone())
        .unwrap();
    d.drain().unwrap();
    let m = MailMsg::Drop {
        to: bob,
        envelope: vec![5; SIZES[1]],
    };
    d.handle(who, m, 20_000).unwrap();
    assert!(d.unsaved());
    let out = d.drain().unwrap();
    assert!(matches!(out[..], [(_, MailMsg::Dropped { n: 1, .. })]));
    assert!(!d.unsaved());
}

// ---------------------------------------------------------------------
// What isn't solved, and what can't be helped
// ---------------------------------------------------------------------

/// **A gap.** The device takes the server's word for when an envelope came.
/// A dishonest server that works together with whoever has a stolen device
/// can say "before it was removed", and the letter counts. Neither of them
/// can do it alone (see `a_stolen_phone_gets_nothing_more`).
#[test]
fn a_dishonest_server_can_backdate_for_a_stolen_device() {
    let (_d, mut c) = pack(25);
    let before = c.host.store().membership().heads();
    let (phone, old_key) = (device(&c, "bob2"), key(&c, "bob2"));
    let core = &mut c.node("bob").unwrap().core;
    core.remove_device(&phone, OnPurpose::default()).unwrap();
    steps(&mut c, 100);
    let l = letter(&c, "bob", ["alice", "bob"], "send money").sign(&old_key);
    let envelope = seal_for(&c, "carl", &l, &device(&c, "alice"));
    let server = c.nodes["alice"].core.server_peer();
    let now = c.host.store().membership().heads();
    for (at, counts) in [(now, 0), (before, 1)] {
        let (id, envelope) = (hash_blake3(&envelope), envelope.clone());
        let m = MailMsg::Mail { id, at, envelope };
        c.net
            .inject_raw(server, peer(&c, "alice"), m.to_frame())
            .unwrap();
        steps(&mut c, 10);
        assert_eq!(texts(&c, "alice", "bob").len(), counts);
    }
}

/// Whether Bob is there must not show in how fast something counts as sent.
#[test]
fn sent_doesnt_say_bob_is_there() {
    let (_d, mut c) = pack(22);
    let mut took = Vec::new();
    for away in [false, true] {
        if away {
            c.go_offline("bob").unwrap();
            c.go_offline("bob2").unwrap();
            steps(&mut c, 60);
        }
        for n in 0..10 {
            say(&mut c, "alice", "bob", &format!("{away} {n}"));
            let start = c.net.now();
            c.run_until(100, |c| c.nodes["alice"].core.private_all_sent())
                .unwrap();
            took.push(c.net.now() - start);
            steps(&mut c, 20);
        }
    }
    assert!(took.windows(2).all(|w| w[0] == w[1]), "{took:?}");
}

/// A server that was changed to watch sees who hands over what for whom.
/// Every time. Nobody should promise anything else.
#[test]
fn a_watching_server_sees_it_every_time() {
    let (_d, mut c) = pack(23);
    let server = c.nodes["alice"].core.server_peer();
    let whose: BTreeMap<PeerId, &str> = [
        (peer(&c, "alice"), "alice"),
        (peer(&c, "bob"), "bob"),
        (peer(&c, "carl"), "carl"),
        (peer(&c, "dana"), "dana"),
    ]
    .into();
    let bobs = [device(&c, "bob"), device(&c, "bob2")];
    c.net.record();
    let mut really = Vec::new();
    for n in 0..30 {
        let who = ["alice", "carl", "dana"][n % 3];
        say(&mut c, who, "bob", "hi");
        really.push(who);
        steps(&mut c, 10);
    }
    let mut guess = Vec::new();
    for r in c.net.record().into_iter().filter(|r| r.to == server) {
        if r.bytes[0] == CH_MAIL
            && let Ok(MailMsg::Drop { to, .. }) = MailMsg::decode(&r.bytes[1..])
            && to == bobs[0]
        {
            guess.push(whose[&r.from]);
        }
    }
    assert_eq!(guess, really);
}
