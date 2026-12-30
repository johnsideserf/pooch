//! What the second and third security review of spike 17 found on the way
//! into the server (`r1_`, `r2_` and `r8_`, and `t1_` to `t7_`, after their
//! findings), and the removals of devices that the server doesn't take
//! (spike 15's gap). All but the ones marked otherwise, and `t2_` and
//! `t4_`, were written before the fix and failed.

use pooch_invite::{Invite, join_proof};
use pooch_transport::Transport;
use pooch_wire::Kind;
use pooch_wire::body::ChannelCreate;

use super::review::{named, prove_by_hand, say_by_hand};
use super::*;
use crate::control::invite_transcript;
use crate::host::HostEvent;
use crate::recovery::CodeReplacement;

/// Proves `code` from `peer` for `device`, with an invite link.
fn prove_with_link(
    t: &mut Town,
    peer: PeerId,
    code: &RecoveryCode,
    device: PublicKey,
    link: &str,
) -> Vec<Control> {
    t.c.host.handle(TransportEvent::PeerUp {
        peer,
        inbound: true,
    });
    let nonce = heard_by(&mut t.c, peer).iter().find_map(|c| match c {
        Control::Challenge { nonce, .. } => Some(*nonce),
        _ => None,
    });
    let (server, c) = (t.core("owner").server_peer(), t.c.host.store().community());
    let key = code.key_for(&server.0);
    let tr = recover_transcript(&c, &server.0, &peer.0, &nonce.unwrap(), &device);
    let secret = Invite::from_link(link).unwrap().secret;
    let it = invite_transcript(c, server.0, peer.0, nonce.unwrap(), &tr);
    let hello = Control::Recover {
        key: key.public(),
        device,
        invite: Some((secret.id(), join_proof(&secret, &it))),
        sig: key.sign(&tr),
    };
    say_from(t, peer, vec![Control::Level { level: LEVEL }, hello])
}

fn say_from(t: &mut Town, from: PeerId, all: Vec<Control>) -> Vec<Control> {
    for m in all {
        let frame = Frame::new(m.to_frame()).unwrap();
        t.c.host.handle(TransportEvent::Frame { from, frame });
    }
    heard_by(&mut t.c, from)
}

fn refused(said: &[Control]) -> Option<&str> {
    said.iter().find_map(|c| match c {
        Control::Refused { code, .. } => Some(code.as_str()),
        _ => None,
    })
}

fn new_key(n: u8) -> PublicKey {
    SigningKey::from_seed([n; 32]).public()
}

/// Finding 1: Bob's device key is also his recovery key, and once he is
/// banned he "appeals" with a recovery that hides that he made Carl an
/// admin, on which the ban rests.
#[test]
fn r1_an_appeal_takes_no_recovery() {
    let mut t = town(1790);
    let (bob, carl) = (t.id("bob"), t.id("carl"));
    let c = t.c.host.store().community();
    t.core("owner").set_role(bob, Role::Admin).unwrap();
    t.settle();
    let server = t.core("carl").server_peer();
    let key = t.code.key_for(&server.0);
    let device = t.device_of("bob");
    let body = pooch_wire::body::IdentityRecover {
        next: device.public(),
        devices: None,
    };
    let e = crate::recovery::recover_entry(c, bob, &key, t.heads(), body);
    t.c.host.store_past_the_door(e.bytes());
    t.settle();
    let before = t.heads();
    t.core("bob").set_role(carl, Role::Admin).unwrap();
    t.settle();
    let with = crate::moderation::BanWith::default();
    t.core("carl").ban_member(bob, with).unwrap();
    assert_eq!(t.put_out("bob"), Ended::Banned);
    t.settle();

    let body = pooch_wire::body::IdentityRecover {
        next: new_key(151),
        devices: Some(vec![device.public()]),
    };
    let r = crate::recovery::recover_entry(c, bob, &device, before, body);
    t.core("bob").check_again();
    t.appeal("bob", vec![r.bytes().to_vec()]);
    assert!(!t.c.host.store().contains(&r.id()), "the server took it");
    let state = t.c.host.store().membership().state();
    assert!(state.is_banned(&bob));
    assert_eq!(state.role(&carl), Some(Role::Admin));
}

impl Town {
    /// `who`'s app signs in, hears that it is out and answers with
    /// `entries`.
    pub(super) fn appeal(&mut self, who: &str, entries: Vec<Vec<u8>>) -> Vec<Control> {
        let peer = PeerId([73; 32]);
        self.c.host.handle(TransportEvent::PeerUp {
            peer,
            inbound: true,
        });
        let nonce = heard_by(&mut self.c, peer).iter().find_map(|c| match c {
            Control::Challenge { nonce, .. } => Some(*nonce),
            _ => None,
        });
        let (server, id) = (self.core(who).server_peer(), self.id(who));
        let c = self.c.host.store().community();
        let device = self.device_of(who);
        let tr = device_auth_transcript(&c, &server.0, &peer.0, &nonce.unwrap(), &id);
        let hello = Control::DeviceAuth {
            identity: id,
            device: device.public(),
            sig: device.sign(&tr),
        };
        let level = Control::Level { level: LEVEL };
        let said = say_from(self, peer, vec![level, hello]);
        assert!(refused(&said).is_some(), "{said:?}");
        say_from(self, peer, vec![Control::Appeal { entries }])
    }
}

/// Finding 2: asking for parts that don't exist.
#[test]
fn r2_asking_for_more_doesnt_make_the_hold_longer() {
    let mut t = town(1791);
    let bob = t.id("bob");
    t.core("owner").set_role(bob, Role::Admin).unwrap();
    t.settle();
    let code = t.code.clone();
    let new = new_key(51);
    prove_by_hand(&mut t, &code, new);
    t.core("bob").create_channel("patience", false).unwrap();
    for n in 0..1500u32 {
        t.c.step().unwrap();
        if n % 50 == 0 {
            let part = n / 50 + 1;
            say_by_hand(&mut t, vec![Control::RecoverNext { part }]);
        }
    }
    assert!(t.core("carl").channel("patience").is_ok());
    // The session itself is over, not only the hold.
    let entry = by_hand(&t, &code, bob, new, 150, t.heads());
    say_by_hand(&mut t, vec![Control::RecoverEntry { entry }]);
    assert_ne!(t.devices(bob), [new]);
}

/// Finding 2: a thief with a copy proved it too, before Bob used it. It is
/// worth nothing afterwards, so it can't hold back Bob's new device.
#[test]
fn r2_a_used_code_holds_nothing_back() {
    let mut t = town(1792);
    let bob = t.id("bob");
    t.core("owner").set_role(bob, Role::Admin).unwrap();
    t.settle();
    let code = t.code.clone();
    prove_by_hand(&mut t, &code, new_key(51));
    t.recover().unwrap();
    t.core("new").create_channel("after", false).unwrap();
    for _ in 0..100 {
        t.c.step().unwrap();
    }
    assert!(t.core("carl").channel("after").is_ok());
}

impl Town {
    fn put_bob_out(&mut self) {
        let bob = self.id("bob");
        self.core("owner").remove_member(bob, false).unwrap();
        assert_eq!(self.put_out("bob"), Ended::Removed);
        self.settle();
    }

    fn entry(&self, of: &str, code: &RecoveryCode, device: PublicKey, next: u8) -> Control {
        let entry = by_hand(self, code, self.id(of), device, next, self.heads());
        Control::RecoverEntry { entry }
    }
}

/// Finding 8: the link was good at the proof and is withdrawn, or expires,
/// before the entry comes.
#[test]
fn r8_the_invite_is_asked_again_when_it_is_used() {
    for (seed, expires) in [(1793, false), (1794, true)] {
        let mut t = town(seed);
        let (code, bob) = (t.code.clone(), t.id("bob"));
        t.put_bob_out();
        let link = t.c.invite(None).unwrap();
        let (peer, device) = (PeerId([71; 32]), new_key(51));
        let said = prove_with_link(&mut t, peer, &code, device, &link);
        assert!(matches!(said[..], [Control::RecoverReport { .. }]));
        let want = if expires {
            t.c.host
                .set_clock(|| crate::entries::now_secs() + 400 * 86_400);
            "invite.expired"
        } else {
            t.c.host.revoke_invites().unwrap();
            "invite.withdrawn"
        };
        let entry = t.entry("bob", &code, device, 150);
        let said = say_from(&mut t, peer, vec![entry]);
        assert_eq!(refused(&said), Some(want), "{said:?}");
        assert!(!t.c.host.store().membership().state().is_member(&bob));
    }
}

/// Finding 8: two people who were removed prove one link for one use at the
/// same time.
#[test]
fn r8_a_link_for_one_lets_in_one() {
    let mut t = town(1795);
    let (bob, carl) = (t.id("bob"), t.id("carl"));
    let codes = [t.code.clone(), save(t.core("carl"))];
    t.put_bob_out();
    t.core("owner").remove_member(carl, false).unwrap();
    assert_eq!(t.put_out("carl"), Ended::Removed);
    t.settle();
    let link = t.c.invite(Some(1)).unwrap();
    let peers = [PeerId([71; 32]), PeerId([72; 32])];
    let devices = [new_key(51), new_key(52)];
    for n in 0..2 {
        let said = prove_with_link(&mut t, peers[n], &codes[n], devices[n], &link);
        assert!(matches!(said[..], [Control::RecoverReport { .. }]));
    }
    let entry = t.entry("bob", &codes[0], devices[0], 150);
    let said = say_from(&mut t, peers[0], vec![entry]);
    assert_eq!(refused(&said), None, "{said:?}");
    let entry = t.entry("carl", &codes[1], devices[1], 151);
    let said = say_from(&mut t, peers[1], vec![entry]);
    assert_eq!(refused(&said), Some("invite.used_up"), "{said:?}");
    let state = t.c.host.store().membership().state();
    assert!(state.is_member(&bob) && !state.is_member(&carl));
}

fn removal(device: PublicKey) -> (Kind, Vec<u8>) {
    let body = Body::DeviceRemove(DeviceChange { device });
    (body.kind(), body.encode())
}

/// Finding 4 of the first review, in the thief's own app: "remove the
/// laptop", written as if two years ago, would void all that the laptop did
/// since.
#[test]
fn a_backdated_removal_takes_nothing_away() {
    let mut t = town(1796);
    let owner = t.id("owner");
    t.c.link_device("stolen", "owner").unwrap();
    t.settle();
    let long_ago = t.heads();
    t.core("owner").create_channel("honest", false).unwrap();
    t.settle();
    // What is that new, a removal may have missed.
    t.wait(pooch_sync::GRACE);
    let (stolen, laptop) = (t.device_of("stolen"), t.key("owner"));
    let e = t.signed(&stolen, owner, long_ago, 1, removal(laptop));
    // Its own connection, and somebody else's.
    for by in ["stolen", "carl"] {
        t.core(by).receive_unanchored(e.bytes());
        t.steps();
        assert!(!t.c.host.store().contains(&e.id()), "from {by}");
    }
    let state = t.c.host.store().membership().state();
    assert!(state.channels.values().any(|c| c.name == "honest"));
    // (Carl's app has seen the entry, and believes it.)
    assert!(t.core("bob").channel("honest").is_ok());
    assert!(t.devices(owner).contains(&laptop));
}

/// Spike 15's gap: the phone was removed long ago, and a friend passes on
/// what it signs as if it hadn't heard.
#[test]
fn a_device_that_is_out_takes_nobody_out() {
    let mut t = town(1797);
    let bob = t.id("bob");
    let (laptop, phone) = (t.key("bob"), t.device_of("phone"));
    let before = t.heads();
    t.remove("bob", phone.public());
    assert_eq!(t.put_out("phone"), Ended::DeviceRemoved);
    t.settle();
    let add = Body::DeviceAdd(DeviceChange {
        device: new_key(99),
    });
    let add = (add.kind(), add.encode());
    for (n, what) in [removal(laptop), add].into_iter().enumerate() {
        let e = t.signed(&phone, bob, before.clone(), n as u64, what);
        t.core("carl").receive_unanchored(e.bytes());
        t.steps();
        // What it adds never counts by the rules, so it's no matter whether
        // the server has it.
        let taken = t.c.host.store().contains(&e.id());
        assert_eq!(taken, n == 1);
        assert_eq!(t.devices(bob), [laptop]);
    }
    assert_eq!(t.devices(bob), [laptop]);
    assert_eq!(t.core("bob").ended(), None);
}

// ------------------------------------------- written along with the fix

impl Town {
    fn wait(&mut self, ticks: u64) {
        for _ in 0..ticks {
            self.c.step().unwrap();
        }
    }

    fn has_channel(&self, name: &str) -> bool {
        let state = self.c.host.store().membership().state();
        state.channels.values().any(|c| c.name == name)
    }

    fn make_admin(&mut self, who: &str) {
        let id = self.id(who);
        self.core("owner").set_role(id, Role::Admin).unwrap();
        self.settle();
    }
}

/// A thief whose device signs something new all the time: Bob's removal is
/// always behind, and gets through all the same.
#[test]
fn signing_without_a_pause_doesnt_put_a_removal_off() {
    let mut t = town(1800);
    t.make_admin("bob");
    let phone = t.key("phone");
    t.slow();
    let mut ticks = 0;
    while t.devices(t.id("bob")).contains(&phone) {
        assert!(ticks < 200, "still there");
        if ticks == 40 {
            t.remove("bob", phone);
        }
        if t.core("phone").ended().is_none() {
            // By a modified app: ours stops when so many are unconfirmed.
            let body = Body::ChannelCreate(ChannelCreate {
                name: format!("busy-{ticks}"),
                topic: String::new(),
            });
            let s = t.core("phone").store();
            let on = s.heads(&s.community());
            let key = t.device_of("phone");
            let what = (body.kind(), body.encode());
            let e = t.signed(&key, t.id("bob"), on, 1, what);
            let seq = 900 + ticks;
            let e = Entry {
                seq,
                ..e.entry().clone()
            };
            t.core("phone").receive_unanchored(e.sign(&key).bytes());
        }
        t.c.step().unwrap();
        ticks += 1;
    }
    assert!(t.has_channel("busy-0"));
    assert_eq!(t.put_out("phone"), Ended::DeviceRemoved);
    t.settle();
    assert!(!t.core("bob").is_removing());
}

/// The same with a removal by an app that never catches up: what it missed
/// is only ever a few seconds old, so it goes through too.
#[test]
fn a_removal_may_have_missed_the_last_seconds_and_no_more() {
    for (seed, wait, taken) in [(1801, 0, true), (1802, pooch_sync::GRACE + 1, false)] {
        let mut t = town(seed);
        t.make_admin("bob");
        let (bob, phone) = (t.id("bob"), t.key("phone"));
        let laptop = t.device_of("bob");
        let before = t.heads();
        t.core("phone").create_channel("new", false).unwrap();
        while !t.has_channel("new") {
            t.c.step().unwrap();
        }
        t.wait(wait);
        let e = t.signed(&laptop, bob, before, 1, removal(phone));
        let peer = t.c.nodes["bob"].net.local_peer();
        let entry = e.bytes().to_vec();
        say_from(&mut t, peer, vec![Control::RemoveDevice { entry }]);
        assert_eq!(t.c.host.store().contains(&e.id()), taken, "{wait}");
        assert_eq!(t.has_channel("new"), !taken);
    }
}

/// Removed on the train: once the laptop is back it has seen what the phone
/// did meanwhile, signs again, and nothing of that falls.
#[test]
fn a_removal_made_offline_goes_through_later_and_voids_nothing() {
    let mut t = town(1803);
    t.make_admin("bob");
    let phone = t.key("phone");
    t.cut("bob");
    t.remove("bob", phone);
    let general = t.general;
    assert!(t.core("bob").say(general, "not yet").is_err());
    t.core("phone").create_channel("meanwhile", false).unwrap();
    t.wait(pooch_sync::GRACE + 50);
    // Also if the app was closed in between.
    t.c.restart("bob").unwrap();
    assert!(t.core("bob").is_removing());
    t.c.reconnect("bob");
    assert_eq!(t.put_out("phone"), Ended::DeviceRemoved);
    t.settle();
    assert!(t.has_channel("meanwhile"));
    assert!(!t.core("bob").is_removing());
    t.say("bob", "just me now");
    assert!(t.sees("carl", "just me now"));
}

/// Two of Bob's devices put each other out at the same moment: the one the
/// server hears first stays. By the rules alone, both would be gone.
#[test]
fn of_two_devices_that_remove_each_other_one_stays() {
    let mut t = town(1804);
    let (laptop, phone) = (t.key("bob"), t.key("phone"));
    t.cut("bob");
    t.cut("phone");
    t.remove("bob", phone);
    t.remove("phone", laptop);
    t.c.reconnect("bob");
    t.c.reconnect("phone");
    t.wait(300);
    let left = t.devices(t.id("bob"));
    assert_eq!(left.len(), 1);
    let (stays, goes) = if left == [laptop] {
        ("bob", "phone")
    } else {
        ("phone", "bob")
    };
    assert_eq!(t.put_out(goes), Ended::DeviceRemoved);
    t.settle();
    assert_eq!(t.core(stays).ended(), None);
    assert!(!t.core(stays).is_removing() && !t.core(goes).is_removing());
}

/// A restarted server knows of nothing that is a few seconds old. An honest
/// removal goes through, one from long ago doesn't.
#[test]
fn a_restarted_server_asks_the_same() {
    let mut t = town(1805);
    t.make_admin("bob");
    let bob = t.id("bob");
    let before = t.heads();
    t.core("bob").create_channel("honest", false).unwrap();
    t.settle();
    t.c.restart_host().unwrap();
    let (laptop, phone) = (t.key("bob"), t.device_of("phone"));
    let e = t.signed(&phone, bob, before, 1, removal(laptop));
    assert!(t.c.host.take_in(e.bytes()).is_err());
    t.settle();
    t.remove("bob", phone.public());
    assert_eq!(t.put_out("phone"), Ended::DeviceRemoved);
    t.settle();
    assert!(t.has_channel("honest"));
}

/// Bob's phone puts out his laptop while he is using his code: that waits,
/// and what waited is asked about again when it is let go.
#[test]
fn what_was_held_back_goes_through_the_door_too() {
    let mut t = town(1806);
    let bob = t.id("bob");
    let code = t.code.clone();
    let new = new_key(51);
    prove_by_hand(&mut t, &code, new);
    let device = t.key("bob");
    let out = Body::DeviceRemove(DeviceChange { device });
    let out = t.core("phone").sign_and_add(None, &out).unwrap();
    t.wait(40);
    let entry = by_hand(&t, &code, bob, new, 150, t.heads());
    let said = say_by_hand(&mut t, vec![Control::RecoverEntry { entry }]);
    assert!(matches!(said.last(), Some(Control::Welcome { .. })));
    t.wait(100);
    assert!(!t.c.host.store().contains(&out));
    assert_eq!(t.devices(bob), [new]);
}

/// Finding 2: somebody with a copy of the code who proves it over and over
/// holds Bob's devices back for a while, and then a third of the time.
#[test]
fn a_copy_of_the_code_cant_silence_the_person() {
    let mut t = town(1807);
    t.make_admin("bob");
    let code = t.code.clone();
    let bob = t.id("bob");
    let mut held = Vec::new();
    for n in 0..6000u32 {
        if n % 20 == 0 {
            prove_by_hand(&mut t, &code, new_key(51));
        }
        if n == 1500 {
            t.core("bob").create_channel("patience", false).unwrap();
        }
        t.c.step().unwrap();
        held.push(t.c.host.node().held().contains(&bob));
        if n == 1600 {
            assert!(t.has_channel("patience"));
        }
    }
    let share = |all: &[bool]| all.iter().filter(|h| **h).count() * 100 / all.len();
    assert_eq!(share(&held[20..1000]), 100, "long enough for one recovery");
    assert!(share(&held[1500..]) <= 35, "{}", share(&held[1500..]));
    // And Bob can still recover, now that it isn't held for him.
    t.recover().unwrap();
    assert_eq!(t.devices(bob), [t.key("new")]);
}

/// Finding 1, the other kinds: an appeal that is right brings nothing along
/// that has nothing to do with it.
#[test]
fn an_appeal_takes_only_decisions() {
    let mut t = town(1808);
    let (bob, carl) = (t.id("bob"), t.id("carl"));
    t.make_admin("bob");
    t.make_admin("carl");
    t.cut("bob");
    let ban = crate::moderation::BanWith::default;
    let good = t.core("bob").ban_member(carl, ban()).unwrap();
    let add = t.core("bob").add_device(new_key(52)).unwrap();
    let entries: Vec<Vec<u8>> = [good, add]
        .iter()
        .map(|id| t.core("bob").store().get(id).unwrap().bytes().to_vec())
        .collect();
    t.core("carl").ban_member(bob, ban()).unwrap();
    t.wait(100);
    let state = t.c.host.store().membership().state();
    assert!(state.is_banned(&bob));
    let said = t.appeal("bob", entries);
    let in_again = |c: &Control| matches!(c, Control::Welcome { .. });
    assert!(said.iter().any(in_again), "{said:?}");
    let store = t.c.host.store();
    assert!(store.contains(&good) && !store.contains(&add));
}

/// A copy of the server's files while it runs, to put back later: only the
/// log, or `all` of them. Not the lock, which holds nothing and which Windows
/// lets nobody else read.
fn files_in(dir: &std::path::Path, all: bool) -> Vec<(std::path::PathBuf, Vec<u8>)> {
    std::fs::read_dir(dir)
        .unwrap()
        .map(|f| f.unwrap().path())
        .filter(|p| p.is_file() && !p.ends_with("lock"))
        .filter(|p| all || p.ends_with("entries.log"))
        .map(|p| (p.clone(), std::fs::read(p).unwrap()))
        .collect()
}

/// The phone removed the tablet, and the laptop the phone, neither knowing of
/// the other. Both were taken. A server that was put back gets them in the
/// other order, in which the phone was out already.
///
/// `late`: at first there is only Carl, who has the entries, but not the
/// server's own word that it had them.
#[test]
fn a_server_that_was_put_back_doesnt_mind_the_order() {
    for (seed, all, late) in [
        (1813, false, false),
        (1814, true, false),
        (1815, true, true),
    ] {
        let mut t = town(seed);
        let bob = t.id("bob");
        t.c.link_device("tablet", "bob").unwrap();
        t.settle();
        let files = files_in(&t.c.host_dir, all);
        let (at, tablet) = (t.heads(), t.key("tablet"));
        let (phone, laptop) = (t.device_of("phone"), t.device_of("bob"));
        let first = t.signed(&phone, bob, at.clone(), 1, removal(tablet));
        let second = t.signed(&laptop, bob, at, 2, removal(phone.public()));
        if late {
            t.cut("carl");
        }
        t.c.host.take_in(first.bytes()).unwrap();
        t.c.host.take_in(second.bytes()).unwrap();
        t.wait(300);
        t.core("owner").create_channel("since", false).unwrap();
        t.wait(300);
        if late {
            t.hand_all("carl");
        }
        let (heads, devices) = (t.heads(), t.devices(bob));
        assert_eq!(devices, [laptop.public()]);
        for (path, bytes) in files {
            std::fs::write(path, bytes).unwrap();
        }
        if late {
            t.cut("owner");
            t.cut("bob");
        }
        t.c.restart_host().unwrap();
        t.c.host.take_in(second.bytes()).unwrap();
        if all {
            // It doesn't know yet that it was put back.
            assert!(t.c.host.take_in(first.bytes()).is_err());
        }
        if late {
            t.c.reconnect("carl");
            t.wait(300);
            assert!(!t.c.host.store().contains(&first.id()));
            t.c.reconnect("owner");
        }
        for _ in 0..MAX {
            if t.heads() == heads {
                break;
            }
            t.c.step().unwrap();
        }
        assert_eq!((t.heads(), t.devices(bob)), (heads, devices), "{all}");
    }
}

// ----------------------------------- the third review (`t` and its finding)

/// Finding 1: more loose ends than a removal can cite, by the stolen phone
/// or by anybody else. Bob's app ties them together first.
#[test]
fn t1_loose_ends_dont_keep_a_device_in() {
    for (seed, by) in [(1820, "phone"), (1823, "carl")] {
        let mut t = town(seed);
        let (bob, author) = (t.id("bob"), t.id(by));
        let (phone, key) = (t.key("phone"), t.device_of(by));
        let start = t.heads();
        let many = crate::report::MAX_OWN + 300;
        // Bob's app has them all before the server ties them together.
        for n in 0..many {
            let e = t.signed(&key, author, start.clone(), n as u64, named("junk"));
            t.c.host.store_past_the_door(e.bytes());
            t.core("bob").receive_unanchored(e.bytes());
        }
        let c = t.c.host.store().community();
        assert!(t.core("bob").store().heads(&c).len() >= many);
        let (dialled, len) = (t.core("bob").connect_count(), t.c.host.store().len());
        t.remove("bob", phone);
        t.wait(1200);
        assert_eq!(t.core("bob").connect_count(), dialled, "{by}: thrown out");
        assert!(!t.devices(bob).contains(&phone), "{by}: still there");
        assert!(!t.core("bob").is_removing());
        let more = t.c.host.store().len() - len;
        assert!(more < 40, "{by}: {more} entries for one removal");
    }
}

/// Finding 1: a removal that is too big, or isn't one, costs nobody the
/// connection.
#[test]
fn t1_a_removal_that_cant_be_read_ends_no_session() {
    let mut t = town(1824);
    let peer = t.c.nodes["bob"].net.local_peer();
    let too_big = crate::control::MAX_RECOVER_ENTRY + 1;
    for len in [too_big, 5] {
        while t.c.host.next_event().is_some() {}
        for _ in 0..3 {
            let entry = vec![0; len];
            let said = say_from(&mut t, peer, vec![Control::RemoveDevice { entry }]);
            assert_eq!(refused(&said), None, "{len}");
        }
        assert!(t.c.host.signed_in().any(|(p, ..)| p == peer));
    }
}

/// Finding 3: Bob removes the phone and then the laptop he is at, offline.
/// The laptop's own removal waits for the other, whenever it gets through.
#[test]
fn t3_a_device_goes_last() {
    for shift in 0..20 {
        let mut t = town(1821);
        let bob = t.id("bob");
        t.make_admin("bob");
        t.c.link_device("tablet", "bob").unwrap();
        t.settle();
        let (phone, laptop, tablet) = (t.key("phone"), t.key("bob"), t.key("tablet"));
        t.cut("bob");
        t.core("phone").create_channel("meanwhile", false).unwrap();
        t.wait(pooch_sync::GRACE + 50 + shift);
        t.remove("bob", phone);
        let this = OnPurpose {
            this_device: true,
            ..OnPurpose::default()
        };
        t.core("bob").remove_device(&laptop, this).unwrap();
        t.slow();
        t.c.reconnect("bob");
        t.wait(600);
        assert_eq!(t.devices(bob), [tablet], "{shift}");
        assert!(t.has_channel("meanwhile"), "{shift}");
    }
}

/// Finding 6: the line dies just as the laptop replaces the code, and the
/// phone replaces it meanwhile. The laptop's try came to nothing, and it
/// goes on as before.
#[test]
fn t6_a_replacement_that_isnt_taken_costs_nothing() {
    let mut t = town(1822);
    let old = t.code.clone();
    t.core("bob").replace_code(&old).unwrap();
    // Nothing of that has left the laptop.
    t.cut("bob");
    let laptop = t.core("bob");
    assert_eq!(laptop.code_replacement().unwrap(), CodeReplacement::Waiting);
    // The old one is the one that works, and there is no other to show.
    assert_eq!(laptop.code_status().unwrap(), CodeStatus::Saved);
    t.core("phone").replace_code(&old).unwrap();
    // (The code was made on the laptop.)
    let is = t.core("phone").code_status().unwrap();
    assert_eq!(is, CodeStatus::Elsewhere);
    t.wait(300);
    t.c.reconnect("bob");
    t.wait(600);
    let is = t.core("bob").code_replacement().unwrap();
    assert_eq!(is, CodeReplacement::Refused);
    let is = t.core("phone").code_replacement().unwrap();
    assert_eq!(is, CodeReplacement::Taken);
    let general = t.general;
    let said = t.core("bob").say(general, "still here").map(|_| ());
    t.wait(600);
    let rejected = t.c.host.node().rejected();
    assert!(rejected.is_empty(), "{rejected:?}");
    assert!(said.is_ok() && t.sees("carl", "still here"), "{said:?}");
    assert_eq!(t.core("phone").code_status().unwrap(), CodeStatus::Waiting);
}

/// Finding 6: a replacement that is still open outlives a restart, and is
/// taken once there is a connection.
#[test]
fn t6_an_open_replacement_outlives_a_restart() {
    let mut t = town(1828);
    let old = t.code.clone();
    t.core("bob").replace_code(&old).unwrap();
    t.cut("bob");
    t.c.restart("bob").unwrap();
    let is = t.core("bob").code_replacement().unwrap();
    assert_eq!(is, CodeReplacement::Waiting);
    assert_eq!(t.refusal(&old), None, "the old one still works");
    t.c.reconnect("bob");
    t.wait(300);
    let is = t.core("bob").code_replacement().unwrap();
    assert_eq!(is, CodeReplacement::Taken);
    assert_eq!(t.refusal(&old).as_deref(), Some("recovery.used"));
    let next = save(t.core("bob"));
    assert_eq!(t.refusal(&next), None);
}

/// Finding 6: somebody recovers on the computer where a replacement is
/// open. Whichever of the two the server takes, its next code is on the disk.
#[test]
fn t6_recovering_goes_on_with_the_next_code_of_an_open_replacement() {
    let mut t = town(1829);
    let old = t.c.owner_code().clone();
    t.core("owner").replace_code(&old).unwrap();
    let me = t.c.nodes["owner"].dir.clone();
    t.c.nodes.remove("owner");
    let next = std::fs::read(me.join("recovery-code.next")).unwrap();
    let dir = t.dir.path().to_path_buf();
    let mut r = t.proof(&old, &dir);
    assert!(r.unfinished().is_none(), "nobody said yes to a recovery");
    let ask = r.ask().unwrap();
    let ask = t.c.call(&r, ask).unwrap();
    r.answered(ask).unwrap();
    let hand_in = r.hand_in("owner").unwrap();
    let c = t.c.call(&r, hand_in).unwrap();
    assert_eq!(r.finish(c).unwrap(), me);
    t.c.reopen("owner", &me).unwrap();
    t.wait(300);
    let is = t.core("owner").code_status().unwrap();
    assert_eq!(is, CodeStatus::Waiting);
    let waiting = std::fs::read(me.join("recovery-code.waiting")).unwrap();
    assert!(waiting == next, "another code");
}

/// Note a: on a slow line Bob's app signs the removal several times before
/// the first has come back. The server takes one.
#[test]
fn t7_a_device_is_removed_once() {
    let mut t = town(1825);
    let phone = t.key("phone");
    t.c.net.set_faults(pooch_transport_mem::Faults {
        min_delay: 30,
        max_delay: 30,
        ..pooch_transport_mem::Faults::NONE
    });
    t.remove("bob", phone);
    t.wait(600);
    let m = t.c.host.store().membership();
    let removals = m.entries().iter().filter(|e| {
        let body = Body::decode(e.entry().kind, &e.entry().body);
        matches!(body, Ok(Body::DeviceRemove(b)) if b.device == phone)
    });
    assert_eq!(removals.count(), 1);
}

/// The server's folder is put back to what it was some time ago: only the
/// log, or all of it. It gets its own history back from the members, in
/// whatever order, and doesn't argue with it.
#[test]
fn a_server_that_was_put_back_takes_its_history_again() {
    for (seed, all) in [(1809, false), (1810, true)] {
        let mut t = town(seed);
        t.make_admin("bob");
        let bob = t.id("bob");
        let files = files_in(&t.c.host_dir, all);
        assert!(!files.is_empty());
        let (len, before) = (t.c.host.store().len(), t.heads());
        // An entry that never counted, on which others build: the phone
        // adds a device in the seconds that Bob's removal has missed.
        let phone = t.device_of("phone");
        let laptop = t.device_of("bob");
        let add = t.core("phone").add_device(new_key(52)).unwrap();
        while !t.c.host.store().contains(&add) {
            t.c.step().unwrap();
        }
        let e = t.signed(&laptop, bob, before, 1, removal(phone.public()));
        t.c.host.take_in(e.bytes()).unwrap();
        assert_eq!(t.put_out("phone"), Ended::DeviceRemoved);
        t.settle();
        t.core("bob").create_channel("since", false).unwrap();
        t.settle();
        t.recover().unwrap();
        t.settle();
        t.wait(300);
        let (heads, devices) = (t.heads(), t.devices(bob));
        for (path, bytes) in files {
            std::fs::write(path, bytes).unwrap();
        }
        t.c.restart_host().unwrap();
        assert_eq!(t.c.host.store().len(), len);
        // (Only the history: what else such a server needs is spike 8's.)
        for _ in 0..MAX {
            if t.heads() == heads {
                break;
            }
            t.c.step().unwrap();
        }
        assert_eq!((t.heads(), t.devices(bob)), (heads, devices), "{all}");
        // Finding 4 of the third review: whoever runs the server is told
        // both, on the spot and in what `pooch doctor` reads. (With the
        // whole folder put back it has everything again by the time that
        // somebody shows it what it had stated. Then there is no news.)
        t.wait(600);
        let told = t.told_of_history();
        if all {
            assert_eq!(told, []);
        } else {
            assert_eq!(told, [HostEvent::PutBack, HostEvent::HistoryBack]);
        }
        assert!(!t.noted_put_back(), "{all}");
    }
}

impl Town {
    fn told_of_history(&mut self) -> Vec<HostEvent> {
        std::iter::from_fn(|| self.c.host.next_event())
            .filter(|e| matches!(e, HostEvent::PutBack | HostEvent::HistoryBack))
            .collect()
    }

    fn noted_put_back(&self) -> bool {
        let host = self.c.host.profile().config.host.as_ref();
        host.unwrap().put_back
    }
}

/// Finding 4: what no member has stays missing, and then the note stays
/// too, also after a restart.
#[test]
fn t4_a_server_that_never_gets_everything_goes_on_saying_so() {
    let mut t = town(1826);
    let files = files_in(&t.c.host_dir, true);
    for who in ["owner", "bob", "phone"] {
        t.cut(who);
    }
    let (key, bob) = (t.device_of("bob"), t.id("bob"));
    let gone = t.forge(&key, bob, t.heads(), 1, named("gone"));
    t.wait(300);
    let s = t.c.host.node().last_statement().unwrap().clone();
    assert!(s.logs.iter().any(|l| l.heads.contains(&gone)));
    t.c.nodes.remove("carl");
    for (path, bytes) in files {
        std::fs::write(path, bytes).unwrap();
    }
    t.c.restart_host().unwrap();
    t.c.reconnect("bob");
    t.wait(300);
    assert!(!t.noted_put_back(), "nothing says so yet");
    let from = t.c.nodes["bob"].net.local_peer();
    let mut frame = vec![crate::control::CH_SYNC];
    let s = Box::new(pooch_sync::StatementDelta::new(&s, None));
    frame.extend(pooch_sync::Message::Statement(s).encode());
    let frame = Frame::new(frame).unwrap();
    t.c.host.handle(TransportEvent::Frame { from, frame });
    t.wait(1200);
    assert_eq!(t.told_of_history(), [HostEvent::PutBack]);
    assert!(t.noted_put_back());
    t.c.restart_host().unwrap();
    t.wait(2);
    assert_eq!(t.told_of_history(), [HostEvent::PutBack]);
    assert!(t.noted_put_back());
}

/// Finding 2: the ten seconds and the minute are real time, also on a
/// server that gets to fewer ticks than it should.
#[test]
fn t2_a_slow_server_stretches_neither_the_grace_nor_the_hold() {
    let mut t = town(1827);
    t.make_admin("bob");
    let (bob, phone, laptop) = (t.id("bob"), t.key("phone"), t.device_of("bob"));
    let peer = t.c.nodes["bob"].net.local_peer();
    let before = t.heads();
    t.c.host.time_is(100_000);
    t.core("phone").create_channel("new", false).unwrap();
    while !t.has_channel("new") {
        t.c.step().unwrap();
    }
    t.c.host.time_is(100_000 + pooch_sync::GRACE);
    let e = t.signed(&laptop, bob, before, 1, removal(phone));
    let entry = e.bytes().to_vec();
    say_from(&mut t, peer, vec![Control::RemoveDevice { entry }]);
    assert!(!t.c.host.store().contains(&e.id()), "ten seconds are over");

    let code = t.code.clone();
    prove_by_hand(&mut t, &code, new_key(53));
    t.wait(1);
    assert!(t.c.host.node().held().contains(&bob));
    assert!(t.c.host.recovering().contains(&bob));
    t.c.host.time_is(200_000);
    t.wait(2);
    assert!(!t.c.host.node().held().contains(&bob), "so is the minute");
    assert!(!t.c.host.recovering().contains(&bob), "and the session");
}
