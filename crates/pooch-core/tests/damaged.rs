//! Files of a profile that are damaged in the middle: the keys of the
//! channels (`mls.kv`) and the messages that wait (`outbox.kv`).

#![allow(clippy::unwrap_used)]

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use pooch_core::damage::Damage;
use pooch_core::devices::OnPurpose;
use pooch_core::group::Kill;
use pooch_core::memnet::MemCommunity;
use pooch_core::outbox::OutboxState;
use pooch_core::send::Draft;
use pooch_transport_mem::SimRng;
use pooch_wire::body::Body;
use pooch_wire::{Kind, LogId};

const DAY: u64 = 24 * 3_600_000;
const KEYS: &str = "mls.kv";

fn dir_of(c: &MemCommunity, who: &str) -> PathBuf {
    match who {
        "host" => c.host_dir.clone(),
        _ => c.nodes[who].dir.clone(),
    }
}

/// How far everybody's clock is ahead (ms), for each test.
macro_rules! clock {
    ($name:ident) => {{
        static AHEAD: AtomicU64 = AtomicU64::new(0);
        fn clock() -> u64 {
            pooch_core::entries::now_ms() + AHEAD.load(Ordering::Relaxed)
        }
        (&AHEAD, clock as fn() -> u64)
    }};
}

struct Pack {
    _dir: tempfile::TempDir,
    c: MemCommunity,
    general: LogId,
    link: String,
    ahead: &'static AtomicU64,
    clock: fn() -> u64,
}

impl Pack {
    fn new(seed: u64, (ahead, clock): (&'static AtomicU64, fn() -> u64)) -> Pack {
        let dir = tempfile::tempdir().unwrap();
        let mut c = MemCommunity::new(dir.path(), "pack", seed).unwrap();
        let general = c.nodes["owner"].core.channel("general").unwrap();
        let link = c.invite(None).unwrap();
        for who in ["bob", "carl"] {
            c.join(who, &link, None).unwrap();
        }
        let mut p = Pack {
            _dir: dir,
            c,
            general,
            link,
            ahead,
            clock,
        };
        p.clocks();
        p.settle();
        p
    }

    fn clocks(&mut self) {
        for n in self.c.nodes.values_mut() {
            n.core.set_clock(self.clock);
        }
    }

    fn settle(&mut self) {
        self.c.settle(4000).unwrap();
    }

    fn steps(&mut self, n: u32) {
        for _ in 0..n {
            self.c.step().unwrap();
        }
    }

    fn say(&mut self, who: &str, log: LogId, text: &str) {
        self.c.wait_can_post(who, &log, 4000).unwrap();
        self.c.node(who).unwrap().core.say(log, text).unwrap();
        self.settle();
    }

    /// Who reads `text` in `log`.
    fn read_by(&self, log: LogId, text: &str) -> Vec<&str> {
        let reads = |who: &&str| {
            let v = self.c.nodes[*who].core.view(&log);
            v.is_some_and(|v| v.messages.iter().any(|m| m.text == text))
        };
        self.c.nodes.keys().map(|k| &k[..]).filter(reads).collect()
    }

    /// Weeks go by, and everybody writes. Each week has new keys.
    fn weeks(&mut self, n: u32, who: &str) {
        for _ in 0..n {
            self.ahead.fetch_add(8 * DAY, Ordering::Relaxed);
            self.steps(100);
            self.settle();
            self.say(who, self.general, "another week");
        }
    }

    /// Stops `who`, changes its file, and starts it again.
    fn spoil(&mut self, who: &str, file: &str, change: impl FnOnce(&Path)) {
        let path = dir_of(&self.c, who).join(file);
        if who == "host" {
            change(&path);
            self.c.restart_host().unwrap();
        } else {
            self.c.go_offline(who).unwrap();
            change(&path);
            self.c.come_back(who).unwrap();
            if self.c.is_cut(who) {
                self.c.reconnect(who);
            }
        }
        self.clocks();
        self.settle();
    }

    fn lost(&self, who: &str) -> bool {
        !self.c.nodes[who].core.groups().engine().lost().is_empty()
    }
}

fn draft(text: &str) -> Draft {
    Draft::Message {
        text: text.into(),
        reply_to: None,
        mentions: Vec::new(),
    }
}

/// Flips a byte `at` from the start.
fn flip(path: &Path, at: usize) {
    let mut b = std::fs::read(path).unwrap();
    b[at] ^= 1;
    std::fs::write(path, b).unwrap();
}

/// Where the last record begins.
fn last_record(b: &[u8]) -> usize {
    let mut at = 8;
    while let Some(len) = b.get(at..).and_then(|b| b.first_chunk()) {
        let next = at + 12 + u32::from_le_bytes(*len) as usize;
        if next >= b.len() {
            break;
        }
        at = next;
    }
    at.min(b.len())
}

/// The copies that were put aside.
fn aside(dir: &Path) -> Vec<String> {
    let all = std::fs::read_dir(dir).unwrap().flatten();
    let names = all.map(|f| f.file_name().to_string_lossy().into_owned());
    names.filter(|n| n.contains(".damaged-")).collect()
}

/// What is lost are only Commits of others: the log has them all, and
/// nobody notices anything.
#[test]
fn keys_from_others_come_back_by_themselves() {
    let mut p = Pack::new(910, clock!(A));
    let was = std::fs::metadata(dir_of(&p.c, "bob").join(KEYS)).unwrap();
    let was = usize::try_from(was.len()).unwrap();
    let link = p.link.clone();
    for who in ["dora", "eve"] {
        p.c.join(who, &link, None).unwrap();
        p.clocks();
        p.settle();
    }
    p.spoil("bob", KEYS, |f| flip(f, was + 40));
    assert!(!p.lost("bob"));
    let general = p.general;
    p.say("bob", general, "here I am");
    assert_eq!(
        p.read_by(general, "here I am"),
        ["bob", "carl", "dora", "eve", "owner"]
    );
    p.say("dora", general, "hi Bob");
    assert_eq!(
        p.read_by(general, "hi Bob"),
        ["bob", "carl", "dora", "eve", "owner"]
    );
    assert_eq!(aside(&dir_of(&p.c, "bob")).len(), 1);
}

/// A Commit of Bob's own is among what is lost. Before, he took it for
/// wrong, went on sending with the old key and read nothing new, without a
/// word. Once he was put out and is back, all is well.
#[test]
fn who_has_lost_their_place_says_so_and_sends_nothing_with_old_keys() {
    let mut p = Pack::new(901, clock!(B));
    let carl = p.c.identity("carl").unwrap();
    let old = std::fs::read(dir_of(&p.c, "bob").join(KEYS)).unwrap();
    let bob = &mut p.c.node("bob").unwrap().core;
    let dm = bob.open_dm(&[carl]).unwrap().0;
    p.settle();
    p.say("carl", dm, "before");
    p.spoil("bob", KEYS, |f| std::fs::write(f, &old).unwrap());
    assert!(p.lost("bob"));
    let bob = &mut p.c.node("bob").unwrap().core;
    assert!(bob.can_post(&dm).is_err());
    assert!(bob.can_post(&p.general).is_ok(), "only there");
}

/// The same with the change of keys that each week brings.
#[test]
fn an_own_change_of_keys_that_is_lost_is_noticed() {
    for who in ["owner", "bob", "carl"] {
        let (ahead, clock) = clock!(C);
        ahead.store(0, Ordering::Relaxed);
        let mut p = Pack::new(901, (ahead, clock));
        let general = p.general;
        let old = std::fs::read(dir_of(&p.c, who).join(KEYS)).unwrap();
        p.weeks(4, "carl");
        let core = &p.c.nodes["bob"].core;
        let right = core.groups().post_epoch(core.store(), &general);
        p.spoil(who, KEYS, |f| std::fs::write(f, &old).unwrap());
        p.steps(300);
        let core = &p.c.nodes[who].core;
        let now = core.groups().post_epoch(core.store(), &general);
        // Either it is where everybody is, or it says so and sends nothing.
        assert_eq!(now.is_none(), p.lost(who), "{who}: {now:?}");
        assert!(now.is_none() || now == right, "{who}: {now:?}, {right:?}");
        if p.lost(who) && who != "owner" {
            // Put out and back again, all is well.
            let id = p.c.identity(who).unwrap();
            let owner = &mut p.c.node("owner").unwrap().core;
            owner.remove_member(id, false).unwrap();
            p.steps(300);
            let link = p.c.invite(None).unwrap();
            p.c.rejoin(who, &link).unwrap();
            p.clocks();
            p.settle();
            p.say(who, general, "back again");
            assert!(!p.lost(who));
            assert_eq!(p.read_by(general, "back again").len(), 3);
            p.say("owner", general, "good");
            assert!(p.read_by(general, "good").contains(&who));
        }
    }
}

/// All keys are gone. It is said, and what others make for this device from
/// now on is for a key that it has.
#[test]
fn without_any_keys_it_says_so() {
    let mut p = Pack::new(903, clock!(D));
    p.spoil("bob", KEYS, |f| {
        std::fs::write(f, b"whatever it was").unwrap()
    });
    assert!(p.lost("bob"));
    let carl = p.c.identity("carl").unwrap();
    let bob = p.c.identity("bob").unwrap();
    assert!(!p.lost("carl") && !p.lost("owner"));
    p.steps(100);
    let core = &mut p.c.node("carl").unwrap().core;
    let dm = core.open_dm(&[bob]).unwrap().0;
    assert_ne!(carl, bob);
    p.settle();
    p.say("carl", dm, "can you read this?");
    assert!(p.read_by(dm, "can you read this?").contains(&"bob"));
}

/// The server has lost its keys: everybody goes on, people come and go.
#[test]
fn a_server_without_keys_holds_nobody_up() {
    for all in [false, true] {
        let (ahead, clock) = clock!(E);
        ahead.store(0, Ordering::Relaxed);
        let mut p = Pack::new(904, (ahead, clock));
        let general = p.general;
        let old = std::fs::read(dir_of(&p.c, "host").join(KEYS)).unwrap();
        p.weeks(1, "carl");
        let link = p.link.clone();
        p.c.join("dora", &link, None).unwrap();
        p.clocks();
        p.settle();
        // Only the server is there to order anything.
        p.spoil("host", KEYS, |f| match all {
            true => std::fs::write(f, b"whatever it was").unwrap(),
            false => std::fs::write(f, &old).unwrap(),
        });
        let dora = p.c.identity("dora").unwrap();
        let owner = &mut p.c.node("owner").unwrap().core;
        owner.remove_member(dora, false).unwrap();
        p.steps(200);
        p.c.go_offline("dora").unwrap();
        p.c.go_offline("owner").unwrap();
        p.c.join("eve", &link, None).unwrap();
        p.clocks();
        p.settle();
        for who in ["bob", "carl", "eve"] {
            p.say(who, general, &format!("{who} is here"));
            let read = p.read_by(general, &format!("{who} is here"));
            assert_eq!(read, ["bob", "carl", "eve"], "all: {all}");
        }
    }
}

/// The copy that is put aside holds keys that were to be deleted. It goes
/// after three days, also if the clock was wrong when it was made.
#[test]
fn what_is_put_aside_goes_after_three_days() {
    let mut p = Pack::new(905, clock!(F));
    let dir = dir_of(&p.c, "bob");
    let end = usize::try_from(std::fs::metadata(dir.join(KEYS)).unwrap().len()).unwrap();
    p.say("bob", p.general, "one");
    let link = p.link.clone();
    for who in ["dora", "eve"] {
        p.c.join(who, &link, None).unwrap();
        p.settle();
    }
    let was = std::fs::read(dir.join(KEYS)).unwrap();
    p.spoil("bob", KEYS, |f| flip(f, end + 40));
    let names = aside(&dir);
    assert_eq!(names.len(), 1);
    let kept = std::fs::read(dir.join(&names[0])).unwrap();
    assert_eq!(kept.len(), was.len());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(dir.join(&names[0])).unwrap();
        assert_eq!(mode.permissions().mode() & 0o777, 0o600);
    }
    std::fs::write(dir.join("mls.kv.damaged-99999999999999"), "?").unwrap();
    p.ahead.fetch_add(2 * DAY, Ordering::Relaxed);
    p.steps(100);
    assert_eq!(aside(&dir), names, "two days");
    p.ahead.fetch_add(2 * DAY, Ordering::Relaxed);
    p.steps(100);
    assert_eq!(aside(&dir), [""; 0], "four days");
}

const WAIT: &str = "outbox.kv";

/// What waits at `who`'s, with its state.
fn waits(p: &Pack, who: &str) -> Vec<(u64, String, OutboxState)> {
    let items = p.c.nodes[who].core.outbox().items();
    let text = |b: &Body| match b {
        Body::Message(m) => m.text.clone(),
        Body::Edit(e) => format!("edit: {}", e.text),
        b => format!("{:?}", b.kind()),
    };
    items
        .map(|i| (i.id, text(&i.body), i.state.clone()))
        .collect()
}

/// Bob has no connection and writes three messages. The second is damaged.
/// The others are kept, and he decides about them: it could be that the lost
/// record said that one was sent, or thrown away.
#[test]
fn what_waits_is_kept_and_doesnt_go_out_by_itself() {
    let mut p = Pack::new(920, clock!(G));
    let general = p.general;
    let path = dir_of(&p.c, "bob").join(WAIT);
    p.c.cut("bob").unwrap();
    p.steps(100);
    let mut ends = Vec::new();
    for text in ["one", "two", "three"] {
        p.c.node("bob")
            .unwrap()
            .core
            .queue(general, draft(text))
            .unwrap();
        ends.push(std::fs::metadata(&path).unwrap().len() as usize);
    }
    let last = waits(&p, "bob").last().unwrap().0;
    let before = std::fs::read(&path).unwrap();
    p.spoil("bob", WAIT, |f| flip(f, ends[0] + 30));
    let now = waits(&p, "bob");
    let texts: Vec<_> = now.iter().map(|(_, t, _)| &t[..]).collect();
    assert_eq!(texts, ["one", "three"]);
    for (_, t, s) in &now {
        let why = match s {
            OutboxState::NotSent(why) => why,
            s => panic!("{t}: {s:?}"),
        };
        assert!(why.contains("damaged"), "{why}");
    }
    assert_eq!(p.read_by(general, "one"), [""; 0]);
    assert_eq!(p.read_by(general, "three"), [""; 0]);
    let said = p.c.nodes["bob"].core.files_damaged();
    assert_eq!(said, [Damage::Waiting { kept: 2 }]);
    // What was there is put aside as it was.
    let names = aside(&dir_of(&p.c, "bob"));
    assert_eq!(names.len(), 1, "{names:?}");
    let mut kept = std::fs::read(dir_of(&p.c, "bob").join(&names[0])).unwrap();
    kept[ends[0] + 30] ^= 1;
    assert!(kept == before);
    // A new one never gets the number of a lost one.
    let bob = &mut p.c.node("bob").unwrap().core;
    let new = bob.queue(general, draft("four")).unwrap().item;
    assert!(new > last + 1000);
    // If he wants it, it goes.
    bob.retry(now[1].0).unwrap();
    p.settle();
    for (text, n) in [("one", 0), ("two", 0), ("three", 3), ("four", 3)] {
        assert_eq!(p.read_by(general, text).len(), n, "{text}");
    }
    // Once: after the next start nothing is said any more.
    p.c.restart("bob").unwrap();
    assert!(p.c.nodes["bob"].core.files_damaged().is_empty());
    let left: Vec<_> = waits(&p, "bob").into_iter().map(|(_, t, _)| t).collect();
    assert_eq!(left, ["one"]);
}

/// A message went out, and the record that says so is lost. It is in the log
/// here, so nobody is asked about it, and it isn't there twice.
#[test]
fn what_was_sent_isnt_offered_again() {
    let mut p = Pack::new(921, clock!(H));
    let general = p.general;
    let bob = &mut p.c.node("bob").unwrap().core;
    bob.groups_mut().kill_at(Some(Kill::BeforeOutboxDone));
    assert!(bob.queue(general, draft("sent")).is_err());
    let path = dir_of(&p.c, "bob").join(WAIT);
    p.c.go_offline("bob").unwrap();
    // Behind it something else was written, which is damaged.
    let mut b = std::fs::read(&path).unwrap();
    let rest = b[8..].to_vec();
    let at = b.len();
    b.extend(&rest);
    b[at + 20] ^= 1;
    b.extend(rest);
    std::fs::write(&path, b).unwrap();
    p.c.come_back("bob").unwrap();
    p.clocks();
    p.settle();
    assert_eq!(waits(&p, "bob"), []);
    let v = p.c.nodes["carl"].core.view(&general).unwrap();
    let n = v.messages.iter().filter(|m| m.text == "sent").count();
    assert_eq!(n, 1);
}

/// Nothing in the file can be used, and the app starts all the same. It says
/// that something may be gone. An interrupted last write is no damage.
#[test]
fn a_file_of_which_nothing_is_left_stops_nobody() {
    let whole = |f: &Path| std::fs::write(f, b"whatever it was").unwrap();
    let first = |f: &Path| flip(f, 10);
    for (n, change) in [(0, &whole as &dyn Fn(&Path)), (1, &first)] {
        let mut p = Pack::new(922 + n, clock!(I));
        let general = p.general;
        p.c.cut("bob").unwrap();
        p.steps(100);
        let bob = &mut p.c.node("bob").unwrap().core;
        bob.queue(general, draft("gone")).unwrap();
        p.spoil("bob", WAIT, change);
        let said = p.c.nodes["bob"].core.files_damaged();
        assert_eq!(said, [Damage::Waiting { kept: 0 }]);
        p.say("bob", general, "still here");
        assert_eq!(p.read_by(general, "still here").len(), 3);
    }
    let mut p = Pack::new(924, clock!(J));
    let general = p.general;
    p.c.cut("bob").unwrap();
    p.steps(100);
    for text in ["one", "two"] {
        p.c.node("bob")
            .unwrap()
            .core
            .queue(general, draft(text))
            .unwrap();
    }
    p.spoil("bob", WAIT, |f| {
        let b = std::fs::read(f).unwrap();
        std::fs::write(f, &b[..b.len() - 3]).unwrap();
    });
    assert!(p.c.nodes["bob"].core.files_damaged().is_empty());
    assert_eq!(p.read_by(general, "one").len(), 3, "it goes out as always");
    assert_eq!(aside(&dir_of(&p.c, "bob")), [""; 0]);
}

/// The one way out for somebody with another device: take this one out there,
/// and link it anew. Nobody else has to do anything.
#[test]
fn another_device_helps_too() {
    let mut p = Pack::new(925, clock!(K));
    let general = p.general;
    p.c.link_device("bob2", "bob").unwrap();
    p.clocks();
    p.settle();
    p.say("bob", general, "before");
    p.spoil("bob", KEYS, |f| std::fs::write(f, b"whatever").unwrap());
    assert!(p.lost("bob") && !p.lost("bob2"));
    let said = p.c.nodes["bob"].core.files_damaged();
    assert_eq!(said, [Damage::Keys], "and it says so");
    let key = p.c.nodes["bob"].core.profile().device.public();
    let other = &mut p.c.node("bob2").unwrap().core;
    other.remove_device(&key, OnPurpose::default()).unwrap();
    p.settle();
    p.c.link_device("bob3", "bob2").unwrap();
    p.clocks();
    p.settle();
    p.say("bob3", general, "a new start");
    assert!(p.read_by(general, "a new start").contains(&"carl"));
    p.say("carl", general, "welcome");
    assert!(p.read_by(general, "welcome").contains(&"bob3"));
}

/// The keys were gone, and somebody finds an older file and puts it back. It
/// is from before this device published its newest key package.
/// Whoever lets it in somewhere would take that one, and it could never open
/// what is made for it. So it publishes another at once.
#[test]
fn a_key_package_without_its_key_is_replaced() {
    let mut p = Pack::new(928, clock!(O));
    let old = std::fs::read(dir_of(&p.c, "bob").join(KEYS)).unwrap();
    let packages = |p: &Pack| {
        let core = &p.c.nodes["bob"].core;
        let all = core.store().key_entries();
        let of = all.iter().filter(|e| {
            let f = e.entry();
            f.device == core.device() && f.kind == Kind::KEY_PACKAGE
        });
        of.count()
    };
    assert_eq!(packages(&p), 1);
    p.spoil("bob", KEYS, |f| std::fs::write(f, b"whatever").unwrap());
    p.steps(200);
    assert_eq!(packages(&p), 2);
    p.spoil("bob", KEYS, |f| std::fs::write(f, &old).unwrap());
    p.steps(200);
    assert_eq!(packages(&p), 3);
    p.c.restart("bob").unwrap();
    p.clocks();
    p.settle();
    assert_eq!(packages(&p), 3, "once");
    let bob = p.c.identity("bob").unwrap();
    let carl = &mut p.c.node("carl").unwrap().core;
    let dm = carl.open_dm(&[bob]).unwrap().0;
    p.settle();
    p.say("carl", dm, "can you read this?");
    assert!(p.read_by(dm, "can you read this?").contains(&"bob"));
}

/// Somebody was put out and comes back, and nothing of theirs is damaged. Until they
/// are let in again they have no keys, and that isn't a loss: not for one
/// moment does the app say so.
#[test]
fn who_comes_back_isnt_told_that_keys_are_lost() {
    let mut p = Pack::new(929, clock!(P));
    let general = p.general;
    let bob = p.c.identity("bob").unwrap();
    let owner = &mut p.c.node("owner").unwrap().core;
    owner.remove_member(bob, false).unwrap();
    p.steps(300);
    let link = p.c.invite(None).unwrap();
    // Nobody is there who could let him in at once: the server has lost its
    // own keys.
    p.spoil("host", KEYS, |f| std::fs::write(f, b"whatever").unwrap());
    for who in ["owner", "carl"] {
        p.c.cut(who).unwrap();
    }
    p.c.node("bob").unwrap().core.rejoin(&link).unwrap();
    let mut without = 0;
    for n in 0..900 {
        if n == 300 {
            p.c.reconnect("owner");
            p.c.reconnect("carl");
        }
        p.steps(1);
        assert!(!p.lost("bob"), "step {n}");
        let core = &p.c.nodes["bob"].core;
        let back = core.ended().is_none();
        without += u32::from(back && core.can_post(&general).is_err());
    }
    assert!(without > 0, "he was back before he had keys");
    p.settle();
    p.say("bob", general, "back again");
    assert!(p.read_by(general, "back again").contains(&"carl"));
}

/// Nobody can put the owner out. Their way is the recovery code.
#[test]
fn the_owner_helps_themselves_with_the_recovery_code() {
    let mut p = Pack::new(927, clock!(N));
    let general = p.general;
    p.say("carl", general, "before");
    p.spoil("owner", KEYS, |f| std::fs::write(f, b"whatever").unwrap());
    assert!(p.lost("owner"));
    p.c.go_offline("owner").unwrap();
    let code = p.c.owner_code().clone();
    let data = tempfile::tempdir().unwrap();
    p.c.recover("new", data.path(), &code, |_| {}).unwrap();
    p.clocks();
    p.settle();
    assert!(!p.lost("new"));
    p.say("new", general, "the owner is back");
    assert!(p.read_by(general, "the owner is back").contains(&"carl"));
    p.say("carl", general, "welcome back");
    assert!(p.read_by(general, "welcome back").contains(&"new"));
}

/// Old messages can still be read: their keys are kept from everywhere in
/// the file, also if it was just written anew.
#[test]
fn old_messages_can_still_be_read() {
    let (ahead, clock) = clock!(L);
    let mut p = Pack::new(926, (ahead, clock));
    let general = p.general;
    p.say("carl", general, "in the first week");
    p.weeks(2, "carl");
    p.say("carl", general, "in the third");
    p.spoil("bob", KEYS, |f| {
        // (Not the keys: what the group is made of.)
        let b = std::fs::read(f).unwrap();
        let at = b
            .windows(4)
            .position(|w| w == b"/s/{" || w == b"Tree")
            .unwrap();
        flip(f, at);
    });
    for text in ["in the first week", "in the third"] {
        assert!(p.read_by(general, text).contains(&"bob"), "{text}");
    }
    // For good, and not only as long as keys of a lost branch are kept.
    ahead.fetch_add(5 * DAY, Ordering::Relaxed);
    p.steps(300);
    ahead.fetch_add(5 * DAY, Ordering::Relaxed);
    p.steps(300);
    p.c.restart("bob").unwrap();
    for text in ["in the first week", "in the third"] {
        assert!(p.read_by(general, text).contains(&"bob"), "later: {text}");
    }
}

/// A community in which files get damaged, cut or put back at any moment,
/// the server's too. Whoever isn't told that keys are lost goes on with
/// everybody else, whoever is sends nothing, and no message goes without a
/// word or comes twice. Replay one with `DAMAGE_SEED`.
#[test]
fn whatever_happens_to_files_nobody_goes_on_wrongly() {
    let number = |name| std::env::var(name).ok()?.parse::<u64>().ok();
    let cases = number("PROPTEST_CASES").map_or(6, |n| (n / 100).max(1));
    let seeds = number("DAMAGE_SEED").map_or(0..cases, |s| s..s + 1);
    let (mut lost, mut told, mut done) = (0, 0, 0);
    for seed in seeds {
        let (ahead, clock) = clock!(M);
        ahead.store(0, Ordering::Relaxed);
        let mut rng = SimRng::new(seed);
        let mut p = Pack::new(3000 + seed, (ahead, clock));
        let general = p.general;
        const ALL: [&str; 3] = ["owner", "bob", "carl"];
        let mut wrote: Vec<(&str, String)> = Vec::new();
        let mut waiting: BTreeSet<&str> = BTreeSet::new();
        let mut copies: BTreeMap<(&str, &str), Vec<u8>> = BTreeMap::new();
        for n in 0..rng.range(6, 16) {
            let who = ALL[rng.index(3)];
            match rng.below(8) {
                0..3 => {
                    let text = format!("{n} by {who}");
                    let core = &mut p.c.node(who).unwrap().core;
                    core.queue(general, draft(&text)).unwrap();
                    wrote.push((who, text));
                }
                3 => {
                    ahead.fetch_add(8 * DAY, Ordering::Relaxed);
                    p.steps(200);
                }
                4 if p.c.is_cut(who) => p.c.reconnect(who),
                4 => p.c.cut(who).unwrap(),
                5 => {
                    for who in ["host", "owner", "bob", "carl"] {
                        for file in [KEYS, WAIT] {
                            let f = dir_of(&p.c, who).join(file);
                            if let Ok(b) = std::fs::read(f) {
                                copies.insert((who, file), b);
                            }
                        }
                    }
                }
                _ => {
                    let who = ["host", "owner", "bob", "carl"][rng.index(4)];
                    let file = if who == "host" {
                        KEYS
                    } else {
                        [KEYS, WAIT][rng.index(2)]
                    };
                    let old = copies.get(&(who, file)).cloned();
                    let change = |f: &Path| {
                        let mut b = std::fs::read(f).unwrap();
                        match rng.below(4) {
                            // (An older outbox looks whole. Nobody can tell.)
                            0 if file == KEYS && old.is_some() => b = old.unwrap(),
                            // (The same for one that lacks whole records: it
                            // is an older one.)
                            1 if file == WAIT => {
                                let last = last_record(&b);
                                b.truncate(last + rng.index(b.len() - last + 1));
                            }
                            1 => b.truncate(rng.index(b.len() + 1)),
                            2 => b = b"whatever".to_vec(),
                            _ => {
                                let at = rng.index(b.len());
                                b[at] ^= 1 << rng.below(8);
                            }
                        }
                        std::fs::write(f, b).unwrap();
                    };
                    if who == "host" {
                        change(&dir_of(&p.c, who).join(file));
                        p.c.restart_host().unwrap();
                    } else {
                        p.c.go_offline(who).unwrap();
                        let f = dir_of(&p.c, who).join(file);
                        let items = |c: &MemCommunity| c.nodes[who].core.outbox().items().count();
                        let before = items(&p.c);
                        change(&f);
                        p.c.come_back(who).unwrap();
                        let said = p.c.nodes[who].core.files_damaged();
                        let said = said.iter().any(|d| matches!(d, Damage::Waiting { .. }));
                        // A cut takes what came last, as it always did.
                        if said || items(&p.c) < before {
                            waiting.insert(who);
                            told += u32::from(said);
                        }
                    }
                    p.clocks();
                }
            }
            p.steps(rng.range(1, 120) as u32);
        }
        for who in ALL {
            p.c.reconnect(who);
        }
        p.steps(600);
        p.settle();
        let well: Vec<&str> = ALL.into_iter().filter(|w| !p.lost(w)).collect();
        let epoch = |p: &Pack, who: &str| {
            let core = &p.c.nodes[who].core;
            core.groups().post_epoch(core.store(), &general)
        };
        let right = well.first().map(|w| epoch(&p, w));
        for who in ALL {
            let now = epoch(&p, who);
            if p.lost(who) {
                lost += 1;
                assert_eq!(now, None, "seed {seed}: {who}");
            } else {
                assert!(now.is_some() && Some(now) == right, "seed {seed}: {who}");
            }
        }
        for who in &well {
            let text = format!("{who} at the end");
            p.say(who, general, &text);
            // (Who has lost their place may still have the key of this week.)
            let read = p.read_by(general, &text);
            assert!(well.iter().all(|w| read.contains(w)), "seed {seed}");
        }
        for (who, text) in &wrote {
            let count = |w: &str| {
                let v = p.c.nodes[w].core.view(&general).unwrap();
                v.messages.iter().filter(|m| m.text == *text).count()
            };
            let most = ALL.into_iter().map(count).max().unwrap();
            assert!(most <= 1, "seed {seed}: twice");
            let here = waits(&p, who).iter().any(|(_, t, _)| t == text);
            let word = here || waiting.contains(who);
            assert!(
                most == 1 || word,
                "seed {seed}: {text} is gone without a word"
            );
        }
        done += 1;
    }
    println!("{done} communities, {lost} lost their keys, {told} told of their outbox");
}
