//! Spike 16 on the in-memory network, with real profiles: who is told that
//! a device was added to an account or removed from it, and how often.
//!
//! Bob has a laptop ("bob") and a phone ("phone"). Carl is somebody else.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use pooch_crypto::{PublicKey, SigningKey};
use pooch_wire::body::{Body, DeviceChange};
use pooch_wire::{EntryId, IdentityId};

use crate::device_news::{DeviceChanged, DeviceNews, FILE};
use crate::devices::OnPurpose;
use crate::member::{AuthState, CoreEvent, MemberCore};
use crate::memnet::MemCommunity;
use crate::{Core, Out};

const MAX: u32 = 4000;
use DeviceChanged::{Added, AddedAndRemoved, Removed};

struct Town {
    _dir: tempfile::TempDir,
    c: MemCommunity,
}

/// Bob's laptop linked his phone.
fn town(seed: u64) -> Town {
    let dir = tempfile::tempdir().unwrap();
    let mut c = MemCommunity::new(dir.path(), "pack", seed).unwrap();
    let link = c.invite(None).unwrap();
    for who in ["bob", "carl"] {
        c.join(who, &link, None).unwrap();
    }
    c.settle(MAX).unwrap();
    c.link_device("phone", "bob").unwrap();
    c.settle(MAX).unwrap();
    Town { _dir: dir, c }
}

fn helper(n: u8) -> PublicKey {
    SigningKey::from_seed([n; 32]).public()
}

impl Town {
    fn core(&mut self, who: &str) -> &mut MemberCore {
        &mut self.c.node(who).unwrap().core
    }

    fn id(&self, who: &str) -> IdentityId {
        self.c.identity(who).unwrap()
    }

    fn key(&self, who: &str) -> PublicKey {
        self.c.nodes[who].core.profile().device.public()
    }

    fn settle(&mut self) {
        self.c.settle(MAX).unwrap();
    }

    fn cut(&mut self, who: &str) {
        self.c.cut(who).unwrap();
        self.c
            .run_until(MAX, |c| *c.nodes[who].core.auth() == AuthState::Offline)
            .unwrap();
    }

    /// For when somebody is cut off, so that nothing settles.
    fn steps(&mut self, n: u32) {
        for _ in 0..n {
            self.c.step().unwrap();
        }
    }

    fn add(&mut self, by: &str, key: PublicKey) -> EntryId {
        self.core(by).add_device(key).unwrap()
    }

    fn remove(&mut self, by: &str, key: PublicKey) -> EntryId {
        let meant = OnPurpose::default();
        self.core(by).remove_device(&key, meant).unwrap();
        for _ in 0..MAX {
            let there = crate::devices::removal_of(self.c.host.store(), &key);
            if let Some(e) = there {
                return e;
            }
            self.c.step().unwrap();
        }
        panic!("{by} couldn't remove it");
    }

    fn news(&self, who: &str) -> Vec<(PublicKey, DeviceChanged)> {
        let all = self.c.nodes[who].core.device_news();
        all.iter().map(|n| (n.device.key, n.what)).collect()
    }

    fn answer(&mut self, who: &str) {
        let until = self.core(who).news_turn();
        self.core(who).answer_device_news(until).unwrap();
    }

    /// How many times it was said that there is news since the last call.
    fn events(&mut self, who: &str) -> usize {
        let core = self.core(who);
        let all = std::iter::from_fn(|| core.next_event());
        all.filter(|e| *e == CoreEvent::DeviceNews).count()
    }

    fn file(&self, who: &str) -> std::path::PathBuf {
        self.c.nodes[who].dir.join(FILE)
    }
}

fn only(core: &MemberCore) -> DeviceNews {
    let mut all = core.device_news();
    assert_eq!(all.len(), 1, "{all:?}");
    all.remove(0)
}

#[test]
fn each_of_your_other_devices_is_told_once_while_connected() {
    let mut t = town(1601);
    t.c.link_device("tablet", "bob").unwrap();
    t.settle();
    for who in ["bob", "phone", "tablet"] {
        t.answer(who);
        t.core(who).enable_events();
    }
    t.add("phone", helper(50));
    t.settle();
    let phone = t.key("phone");
    for who in ["bob", "tablet"] {
        assert_eq!(t.news(who), [(helper(50), Added)], "{who}");
        let n = only(t.core(who));
        assert_eq!(n.added_by.as_ref().map(|d| d.key), Some(phone));
        assert!(n.claimed.is_none() && !n.again && n.device.yours);
        assert_eq!(t.events(who), 1, "{who}");
    }
    assert_eq!(t.news("phone"), [], "it did it itself");
    // Other changes to the membership aren't news about devices.
    t.core("carl").set_profile("Carl", None).unwrap();
    t.settle();
    assert_eq!(t.events("bob"), 0);

    t.remove("phone", helper(50));
    t.settle();
    // Bob hadn't answered, so it is one piece of news about both.
    assert_eq!(t.news("bob"), [(helper(50), AddedAndRemoved)]);
    assert_eq!(t.events("bob"), 1);
    t.answer("tablet");
    let new = t.key("bob");
    t.remove("phone", new);
    t.settle();
    assert_eq!(t.news("tablet"), [(new, Removed)]);
    let n = only(t.core("tablet"));
    assert_eq!(n.removed_by.map(|d| d.key), Some(phone));
}

#[test]
fn it_is_told_once_and_only_once_across_restarts() {
    let mut t = town(1602);
    t.add("phone", helper(50));
    t.settle();
    for _ in 0..2 {
        // Until you answer it stays, but it is no news again.
        t.c.restart("bob").unwrap();
        t.core("bob").enable_events();
        t.settle();
        assert_eq!(t.news("bob"), [(helper(50), Added)]);
        assert_eq!(t.events("bob"), 0);
    }
    assert!(!only(t.core("bob")).again);
    t.answer("bob");
    for _ in 0..2 {
        assert_eq!(t.news("bob"), []);
        t.c.restart("bob").unwrap();
        t.settle();
    }
    // The next change is told, though the device was told about before.
    t.remove("phone", helper(50));
    t.settle();
    assert_eq!(t.news("bob"), [(helper(50), Removed)]);
    t.answer("bob");
    t.c.restart("bob").unwrap();
    t.settle();
    assert_eq!(t.news("bob"), []);
}

#[test]
fn what_happened_while_offline_is_told_when_it_arrives() {
    let mut t = town(1603);
    t.cut("bob");
    t.add("phone", helper(50));
    t.add("phone", helper(51));
    t.steps(200);
    assert_eq!(t.news("bob"), []);
    // Also if the program wasn't running.
    t.c.go_offline("bob").unwrap();
    t.remove("phone", helper(50));
    t.steps(200);
    t.c.come_back("bob").unwrap();
    t.c.reconnect("bob");
    t.settle();
    // Added and gone again: it was there, and may have read things.
    let mut got = t.news("bob");
    got.sort();
    let mut want = [(helper(50), AddedAndRemoved), (helper(51), Added)];
    want.sort();
    assert_eq!(got, want);
    let all = t.core("bob").device_news();
    let both = all.iter().find(|n| n.what == AddedAndRemoved).unwrap();
    let phone = t.key("phone");
    assert_eq!(both.added_by.as_ref().unwrap().key, phone);
    assert_eq!(both.removed_by.as_ref().unwrap().key, phone);
    assert!(!both.device.yours);
    t.c.restart("bob").unwrap();
    t.settle();
    assert_eq!(t.news("bob").len(), 2, "not lost, and not doubled");
}

/// Stopped after the entries were saved and before anything was told.
#[test]
fn what_an_earlier_run_didnt_get_to_tell_is_told_at_the_next_start() {
    let mut t = town(1604);
    let before = std::fs::read(t.file("bob")).unwrap();
    t.add("phone", helper(50));
    t.settle();
    let file = t.file("bob");
    t.c.go_offline("bob").unwrap();
    std::fs::write(&file, before).unwrap();
    t.c.come_back("bob").unwrap();
    let n = only(t.core("bob"));
    assert_eq!((n.device.key, n.what), (helper(50), Added));
    assert!(!n.again, "nothing was lost");
}

#[test]
fn nobody_is_told_about_what_they_did_themselves() {
    let mut t = town(1605);
    // The laptop added the phone, and removes it.
    assert_eq!(t.news("bob"), []);
    t.add("bob", helper(50));
    let phone = t.key("phone");
    t.remove("bob", phone);
    t.settle();
    assert_eq!(t.news("bob"), []);
    t.c.restart("bob").unwrap();
    t.settle();
    assert_eq!(t.news("bob"), []);

    // Removing what somebody else added answers that news.
    let mut t = town(1606);
    t.add("phone", helper(50));
    t.settle();
    assert_eq!(t.news("bob").len(), 1);
    t.remove("bob", helper(50));
    t.settle();
    assert_eq!(t.news("bob"), []);
    assert_eq!(t.news("phone"), [(helper(50), Removed)]);
}

#[test]
fn a_new_device_isnt_told_about_what_came_before_it() {
    let mut t = town(1607);
    // Before the tablet: one device that stays, one that is gone, and one
    // that never counted, because the phone was being removed.
    t.add("bob", helper(50));
    t.add("bob", helper(51));
    t.settle();
    t.remove("bob", helper(51));
    t.settle();
    let phone = t.key("phone");
    let gone = t.remove("bob", phone);
    let void = t.add("phone", helper(52));
    let bytes = t.core("phone").store().get(&void).unwrap().bytes().to_vec();
    // (Only a server that isn't honest takes that one.)
    t.c.host.store_past_the_door(&bytes);
    t.settle();
    assert!(t.core("bob").store().contains(&gone));
    assert_eq!(t.news("bob"), [(helper(52), AddedAndRemoved)]);

    t.c.link_device("tablet", "bob").unwrap();
    t.settle();
    assert!(t.core("tablet").my_devices().len() == 3);
    assert_eq!(t.news("tablet"), []);
    t.c.restart("tablet").unwrap();
    t.settle();
    assert_eq!(t.news("tablet"), []);
    // What comes after it is told.
    t.remove("bob", helper(50));
    t.settle();
    assert_eq!(t.news("tablet"), [(helper(50), Removed)]);
}

/// While the laptop links the tablet, the phone adds something. The
/// laptop's entry doesn't know of that, so the tablet hears of it even
/// though it was there at its first sync.
#[test]
fn a_new_device_is_told_what_the_one_that_added_it_didnt_know() {
    let mut t = town(1608);
    t.cut("phone");
    let sneaked = t.add("phone", helper(50));
    let bytes = t
        .core("phone")
        .store()
        .get(&sneaked)
        .unwrap()
        .bytes()
        .to_vec();
    let keys = crate::profile::NewKeys::generate().unwrap();
    let tablet = SigningKey::from_seed(keys.device).public();
    let added = t.add("bob", tablet);
    t.c.run_until(MAX, |c| c.host.store().contains(&added))
        .unwrap();
    t.c.host.store_past_the_door(&bytes);
    t.c.reconnect("phone");
    let bob = t.id("bob");
    t.c.sign_in_device("tablet", bob, keys).unwrap();
    t.settle();
    assert_eq!(t.news("tablet"), [(helper(50), Added)]);
}

/// The thief's phone adds a device, and that one adds the next. Then the
/// laptop puts the first out, not knowing of the rest.
#[test]
fn a_device_added_by_a_thiefs_device_is_told_with_who_added_it() {
    let mut t = town(1609);
    let bob = t.id("bob");
    let keys = crate::profile::NewKeys::generate().unwrap();
    let theirs = SigningKey::from_seed(keys.device).public();
    let id = t.add("phone", theirs);
    t.c.run_until(MAX, |c| c.host.store().contains(&id))
        .unwrap();
    t.c.sign_in_device("theirs", bob, keys).unwrap();
    t.settle();
    t.add("theirs", helper(50));
    t.settle();
    assert_eq!(t.news("bob"), [(theirs, Added), (helper(50), Added)]);
    let all = t.core("bob").device_news();
    let by = |n: &DeviceNews| n.added_by.as_ref().unwrap().clone();
    assert_eq!(by(&all[0]).key, t.key("phone"));
    assert_eq!(by(&all[1]).key, theirs);
    assert!(by(&all[1]).yours, "until it is removed");
    // Its own newest device is no news to the thief.
    assert_eq!(t.news("theirs"), []);

    // It takes the laptop out as well: the phone hears of it.
    let laptop = t.key("bob");
    t.remove("theirs", laptop);
    t.settle();
    let n = t.core("phone").device_news();
    let gone = n.iter().find(|n| n.device.key == laptop).unwrap();
    assert_eq!(gone.what, Removed);
    assert_eq!(gone.removed_by.as_ref().unwrap().key, theirs);
}

/// Nobody removed it: it is out because the device that added it was
/// removed at that moment.
#[test]
fn a_device_that_falls_with_the_one_that_added_it_says_so() {
    let mut t = town(1610);
    t.c.link_device("tablet", "bob").unwrap();
    t.settle();
    t.answer("phone");
    t.cut("bob");
    t.add("phone", helper(50));
    t.steps(200);
    assert_eq!(t.news("tablet"), [(helper(50), Added)]);
    // Not having seen that. (The app would sign it again when it comes back,
    // so that nothing falls, but the server takes one that is a few seconds
    // behind.)
    let phone = t.key("phone");
    let out = Body::DeviceRemove(DeviceChange { device: phone });
    let out = t.core("bob").sign_and_add(None, &out).unwrap();
    let out = t.core("bob").store().get(&out).unwrap().bytes().to_vec();
    t.c.host.store_past_the_door(&out);
    t.c.reconnect("bob");
    t.settle();
    let all = t.core("tablet").device_news();
    let fell = all.iter().find(|n| n.device.key == helper(50)).unwrap();
    assert_eq!(fell.what, AddedAndRemoved);
    assert_eq!(fell.removed_by, None);
    assert!(
        all.iter()
            .any(|n| (n.device.key, n.what) == (phone, Removed))
    );
    // The laptop removed the phone itself, and learns what fell with it.
    assert_eq!(t.news("bob"), [(helper(50), AddedAndRemoved)]);
}

#[test]
fn a_damaged_or_lost_file_tells_again_rather_than_never() {
    let mut t = town(1611);
    t.add("phone", helper(50));
    t.settle();
    t.answer("bob");
    let file = t.file("bob");
    for damage in [Some("{\"version\":1,\"dev"), Some(""), None] {
        t.c.go_offline("bob").unwrap();
        match damage {
            Some(text) => std::fs::write(&file, text).unwrap(),
            None => std::fs::remove_file(&file).unwrap(),
        }
        t.c.come_back("bob").unwrap();
        t.settle();
        let n = only(t.core("bob"));
        assert_eq!((n.device.key, n.what), (helper(50), Added), "{damage:?}");
        assert!(n.again, "it says that this may be old");
        // Something new meanwhile isn't old.
        t.answer("bob");
        t.c.restart("bob").unwrap();
        t.settle();
        assert_eq!(t.news("bob"), [], "{damage:?}: answered again");
    }
}

#[test]
fn an_answer_covers_what_was_shown_and_nothing_later() {
    let mut t = town(1612);
    t.add("phone", helper(50));
    t.settle();
    let shown = t.core("bob").news_turn();
    t.add("phone", helper(51));
    t.remove("phone", helper(50));
    t.settle();
    t.core("bob").answer_device_news(shown).unwrap();
    let mut got = t.news("bob");
    got.sort();
    let mut want = [(helper(50), AddedAndRemoved), (helper(51), Added)];
    want.sort();
    assert_eq!(got, want);
}

#[test]
fn other_members_device_changes_tell_you_nothing() {
    let mut t = town(1613);
    let file = std::fs::read(t.file("carl")).unwrap();
    t.core("carl").enable_events();
    t.core("owner").enable_events();
    t.add("phone", helper(50));
    t.settle();
    t.remove("phone", helper(50));
    t.settle();
    // Nor does an entry somebody else writes in your name.
    let carl = t.id("carl");
    let body = Body::DeviceAdd(DeviceChange { device: helper(51) });
    let forger = SigningKey::from_seed([99; 32]);
    let store = t.core("bob").store();
    let forged = crate::entries::membership_entry(store, &forger, carl, 1, &body, 5);
    let id = forged.id();
    t.c.host.store_past_the_door(forged.bytes());
    t.settle();
    assert!(t.core("carl").store().contains(&id), "it did arrive");
    for who in ["carl", "owner"] {
        assert_eq!(t.news(who), [], "{who}");
        assert_eq!(t.events(who), 0, "{who}");
    }
    assert_eq!(std::fs::read(t.file("carl")).unwrap(), file);
}

/// Telling, looking and answering: nothing is written to any log and no
/// frame goes out because of it.
#[test]
fn being_told_and_answering_sends_nothing() {
    let mut t = town(1614);
    t.add("phone", helper(50));
    t.settle();
    let sizes = |t: &Town| -> Vec<usize> {
        let nodes = t.c.nodes.values().map(|n| n.core.store().len());
        nodes.chain([t.c.host.store().len()]).collect()
    };
    let before = sizes(&t);
    let core = t.core("bob");
    while !core.drain().unwrap().is_empty() {}
    assert_eq!(core.device_news().len(), 1);
    let until = core.news_turn();
    core.answer_device_news(until).unwrap();
    let outs = core.drain().unwrap();
    let sent = outs.iter().filter(|o| matches!(o, Out::Send { .. }));
    assert_eq!(sent.count(), 0);
    assert!(core.outbox().is_empty());
    t.settle();
    assert_eq!(sizes(&t), before);
}

/// Whatever ends up in a log is made with `Debug` or from an error.
#[test]
fn nothing_about_it_is_in_what_could_be_logged() {
    let mut t = town(1615);
    t.add("phone", helper(50));
    t.settle();
    let key = pooch_crypto::to_hex(&helper(50).0);
    let core = t.core("bob");
    core.enable_events();
    let said = format!("{:?} {:?}", core.news, CoreEvent::DeviceNews);
    assert!(
        !said.contains(&key[..6]) && !said.contains("Added"),
        "{said}"
    );
}

/// An agent's profile neither keeps the file nor tells anything, whether
/// its owner's devices change or its own.
#[test]
fn agents_are_told_nothing() {
    let mut t = town(1616);
    let bob = t.id("bob");
    let link = t.c.invite(None).unwrap();
    t.c.join("robo", &link, Some(bob)).unwrap();
    t.settle();
    t.core("robo").enable_events();
    t.add("phone", helper(50));
    t.settle();
    t.add("robo", helper(51));
    t.settle();
    let robo = t.key("robo");
    t.c.nodes.get_mut("robo").unwrap().core.news.due = true;
    t.core("robo").look_at_devices(false);
    assert_eq!(t.news("robo"), []);
    assert_eq!(t.events("robo"), 0);
    assert!(!t.file("robo").exists() && t.file("bob").exists());
    // And its owner isn't told about its devices.
    let bobs: Vec<PublicKey> = t.news("bob").into_iter().map(|(k, _)| k).collect();
    assert_eq!(bobs, [helper(50)]);
    assert!(!bobs.contains(&robo));
}

/// A thief's phone adds 200 devices, and it is still quick to say so.
#[test]
fn two_hundred_devices_are_one_answer() {
    let mut t = town(1617);
    t.cut("bob");
    for n in 0..200u32 {
        let mut seed = [7; 32];
        seed[..4].copy_from_slice(&n.to_le_bytes());
        // (The app signs only so many before the server has them.)
        if n % 20 == 0 {
            t.steps(100);
        }
        t.add("phone", SigningKey::from_seed(seed).public());
    }
    t.steps(300);
    t.c.reconnect("bob");
    t.settle();
    assert_eq!(t.news("bob").len(), 200);
    t.answer("bob");
    assert_eq!(t.news("bob"), []);
    t.c.restart("bob").unwrap();
    t.settle();
    assert_eq!(t.news("bob"), []);
}

/// The list marks what is new until you answer.
#[test]
fn the_list_marks_new_devices_and_when_this_one_learned_of_them() {
    let mut t = town(1618);
    t.add("phone", helper(50));
    t.settle();
    let of = |t: &mut Town, key: PublicKey| {
        let all = t.core("bob").my_devices();
        all.into_iter().find(|d| d.key == key).unwrap()
    };
    let phone = t.key("phone");
    assert!(!of(&mut t, phone).new, "added here");
    let d = of(&mut t, helper(50));
    assert!(d.new && d.learned.is_some());
    t.answer("bob");
    let d = of(&mut t, helper(50));
    assert!(!d.new && d.learned.is_some());
}

/// A clock that lies: the time told is when this device learned of it.
#[test]
fn a_made_up_time_is_only_a_claim() {
    let mut t = town(1619);
    fn long_ago() -> u64 {
        1_000_000_000_000
    }
    t.core("phone").set_clock(long_ago);
    t.add("phone", helper(50));
    t.settle();
    let n = only(t.core("bob"));
    assert_eq!(n.claimed, Some(long_ago()));
    assert!(n.when > long_ago() + 1000);
}
