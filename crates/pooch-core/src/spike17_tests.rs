//! Spike 17 on the in-memory network, with real profiles: recovery codes
//! from the first screen to a stolen device. The rules by themselves are
//! tested in `pooch-identity` and `pooch-auth`. Inside the crate, so that a
//! test can play a modified app or server.
//!
//! Bob has a laptop ("bob") and a phone ("phone"). Somebody steals the
//! phone. Carl is somebody else.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;

use pooch_auth::RecoveryCode;
use pooch_crypto::{PublicKey, SigningKey};
use pooch_transport::{Frame, PeerId, TransportEvent};
use pooch_wire::body::{Body, DeviceChange, IdentityGenesis, Role};
use pooch_wire::{Entry, EntryId, IdentityId, LogId, SignedEntry};

use crate::control::{
    CH_CONTROL, Control, Ended, LEVEL, device_auth_transcript, recover_transcript,
};
use crate::devices::OnPurpose;
use crate::error::CoreError;
use crate::member::{AuthState, MemberCore};
use crate::memnet::{MemCommunity, OwnerCode};
use crate::recovery::{CodeStatus, Contact, FILE, Recovery, Undo};
use crate::report::Report;
use crate::{Core, Out};

mod door;
mod floods;
mod junk;
mod limits;
mod review;
mod turned;

const MAX: u32 = 4000;

struct Town {
    /// The community's own computers.
    dir: tempfile::TempDir,
    /// Bob's new computer.
    new: tempfile::TempDir,
    c: MemCommunity,
    general: LogId,
    /// What Bob wrote down.
    code: RecoveryCode,
}

fn save(core: &mut MemberCore) -> RecoveryCode {
    let code = core.code_to_save().unwrap();
    let ask = MemberCore::code_questions().unwrap();
    let text = code.text();
    let typed = ask.map(|n| (n, text.group(n)));
    core.confirm_code(&typed).unwrap();
    code
}

fn town(seed: u64) -> Town {
    let dir = tempfile::tempdir().unwrap();
    let mut c = MemCommunity::new(dir.path(), "pack", seed).unwrap();
    let general = c.nodes["owner"].core.channel("general").unwrap();
    let link = c.invite(None).unwrap();
    for who in ["bob", "carl"] {
        c.join(who, &link, None).unwrap();
    }
    c.settle(MAX).unwrap();
    let code = save(&mut c.node("bob").unwrap().core);
    c.link_device("phone", "bob").unwrap();
    c.settle(MAX).unwrap();
    for who in ["owner", "bob", "carl", "phone"] {
        c.wait_can_post(who, &general, MAX).unwrap();
    }
    Town {
        dir,
        new: tempfile::tempdir().unwrap(),
        c,
        general,
        code,
    }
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

    fn say_in(&mut self, who: &str, log: LogId, text: &str) -> EntryId {
        self.c.wait_can_post(who, &log, MAX).unwrap();
        let id = self.core(who).say(log, text).unwrap();
        self.settle();
        id
    }

    fn say(&mut self, who: &str, text: &str) -> EntryId {
        self.say_in(who, self.general, text)
    }

    fn sees(&mut self, who: &str, text: &str) -> bool {
        let general = self.general;
        let view = self.core(who).view(&general);
        view.is_some_and(|v| v.messages.iter().any(|m| m.text == text))
    }

    fn put_out(&mut self, who: &str) -> Ended {
        self.c
            .run_until(MAX, |c| c.nodes[who].core.ended().is_some())
            .unwrap();
        self.core(who).ended().unwrap()
    }

    fn remove(&mut self, by: &str, gone: PublicKey) {
        let meant = OnPurpose::default();
        self.core(by).remove_device(&gone, meant).unwrap();
    }

    fn devices(&self, of: IdentityId) -> Vec<PublicKey> {
        let all = self.c.host.store().membership().devices_of(&of);
        all.into_iter().map(|(k, _)| k).collect()
    }

    fn cut(&mut self, who: &str) {
        self.c.cut(who).unwrap();
        self.c
            .run_until(MAX, |c| *c.nodes[who].core.auth() == AuthState::Offline)
            .unwrap();
    }

    /// Everything the server holds, handed to `to` past the network.
    fn hand_all(&mut self, to: &str) {
        let s = self.c.host.store();
        let bytes = |e: &SignedEntry| e.bytes().to_vec();
        let mut all: Vec<Vec<u8>> = s.membership().entries().iter().map(bytes).collect();
        all.extend(s.key_entries().into_iter().map(bytes));
        for l in s.content_logs() {
            let ids = s.display_order(&l.id(s.community())).unwrap_or_default();
            all.extend(ids.iter().filter_map(|i| s.get(i)).map(bytes));
        }
        for e in all {
            self.core(to).receive_unanchored(&e);
        }
    }

    /// Bob uses his code on his new computer, as "new".
    fn recover(&mut self) -> Result<(), CoreError> {
        let (code, dir) = (self.code.clone(), self.new.path().to_path_buf());
        self.c.recover("new", &dir, &code, |_| ())
    }

    fn proof(&self, code: &RecoveryCode, dir: &Path) -> Recovery {
        Recovery::new(dir, self.c.address().unwrap(), code).unwrap()
    }

    /// What the server says to somebody who tries `code`, if it says no.
    fn refusal(&mut self, code: &RecoveryCode) -> Option<String> {
        let d = tempfile::tempdir().unwrap();
        let mut r = self.proof(code, d.path());
        let c = self.c.call(&r, r.ask().unwrap()).unwrap();
        let said = r.answered(c).err().map(|e| e.code());
        assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 0);
        said
    }
}

/// G1, G3 and G7: the thief throws everybody else out, and the code from a
/// computer that never saw the community brings Bob back as who he was.
#[test]
fn g1_after_a_complete_lockout_the_code_brings_bob_back_on_a_new_computer() {
    let mut t = town(1701);
    let bob = t.id("bob");
    t.core("owner").set_role(bob, Role::Admin).unwrap();
    t.settle();
    t.say("bob", "from before");
    let laptop = t.key("bob");
    t.remove("phone", laptop);
    assert_eq!(t.put_out("bob"), Ended::DeviceRemoved);
    t.settle();
    let stolen = t.say("phone", "from the thief");
    assert_eq!(t.devices(bob), [t.key("phone")], "locked out");

    t.recover().unwrap();
    assert_eq!(t.put_out("phone"), Ended::Recovered);
    t.settle();
    assert_eq!(t.id("new"), bob);
    assert_eq!(t.devices(bob), [t.key("new")]);
    assert!(t.sees("new", "from before"), "with the history");
    t.say("new", "it's me again");
    assert!(t.sees("carl", "it's me again") && t.sees("carl", "from before"));
    assert!(
        t.core("carl").store().contains(&stolen),
        "what was said, was"
    );
    let state = t.core("carl").store().membership().state();
    assert_eq!(state.role(&bob), Some(Role::Admin));

    // And he can go on: another device, and out with it again.
    t.c.link_device("tablet", "new").unwrap();
    t.settle();
    let tablet = t.key("tablet");
    t.remove("new", tablet);
    assert_eq!(t.put_out("tablet"), Ended::DeviceRemoved);
}

/// G3, also for somebody who hands the entries past the server.
#[test]
fn g3_what_the_stolen_phone_signs_later_changes_nothing() {
    let mut t = town(1702);
    let bob = t.id("bob");
    t.cut("phone");
    t.recover().unwrap();
    t.steps();
    // Signed without having seen the recovery.
    let new = t.key("new");
    let helper = SigningKey::from_seed([99; 32]).public();
    let add = t.core("phone").add_device(helper).unwrap();
    let laptop = t.key("bob");
    let out = Body::DeviceRemove(DeviceChange { device: laptop });
    let out = t.core("phone").sign_and_add(None, &out).unwrap();
    let general = t.general;
    let said = t.core("phone").say(general, "still Bob").ok();
    let forged: Vec<Vec<u8>> = [Some(add), Some(out), said]
        .into_iter()
        .flatten()
        .map(|id| t.core("phone").store().get(&id).unwrap().bytes().to_vec())
        .collect();
    assert!(forged.len() >= 2);
    for who in ["carl", "new", "owner"] {
        for e in &forged {
            t.core(who).receive_unanchored(e);
        }
    }
    t.steps();
    assert_eq!(t.devices(bob), [new]);
    for who in ["carl", "new", "owner"] {
        let m = t.core(who).store().membership();
        let all: Vec<_> = m.devices_of(&bob).into_iter().map(|(k, _)| k).collect();
        assert_eq!(all, [new], "{who}");
        assert!(!t.sees(who, "still Bob"), "{who}");
    }
    t.c.reconnect("phone");
    assert_eq!(t.put_out("phone"), Ended::Recovered);
}

/// The encryption, not only the server: channel, private channel and DM.
#[test]
fn old_devices_cant_read_what_is_written_after_a_recovery() {
    let mut t = town(1703);
    let bob = t.id("bob");
    let (dm, _) = t.core("carl").open_dm(&[bob]).unwrap();
    let den = t.core("owner").create_channel("den", true).unwrap();
    t.settle();
    t.core("owner")
        .set_restricted(den, Some(vec![bob]))
        .unwrap();
    t.settle();
    let general = t.general;
    let logs = [("carl", general), ("carl", dm), ("owner", den)];
    let early: Vec<EntryId> = logs
        .iter()
        .map(|(who, log)| t.say_in(who, *log, "early"))
        .collect();
    for id in &early {
        assert!(t.core("phone").open_entry(id).is_some(), "a device then");
    }
    t.recover().unwrap();
    for old in ["phone", "bob"] {
        assert_eq!(t.put_out(old), Ended::Recovered);
    }
    t.settle();
    // Bob is in all three without anybody doing anything.
    for (who, log) in logs {
        let theirs = t.say_in(who, log, "late");
        let mine = t.say_in("new", log, "me too");
        for old in ["phone", "bob"] {
            t.hand_all(old);
            for id in [theirs, mine] {
                assert!(t.core(old).store().contains(&id), "handed over");
                assert!(t.core(old).open_entry(&id).is_none(), "{old} can read");
            }
        }
        for reader in [who, "new"] {
            assert!(t.core(reader).open_entry(&theirs).is_some());
            assert!(t.core(reader).open_entry(&mine).is_some());
        }
    }
}

/// G6, on the server: it doesn't even send the history.
#[test]
fn g6_the_code_doesnt_get_a_banned_or_removed_person_back_in() {
    for (seed, ban) in [(1704, true), (1705, false)] {
        let mut t = town(seed);
        let bob = t.id("bob");
        let want = if ban {
            let with = crate::moderation::BanWith::default();
            t.core("owner").ban_member(bob, with).unwrap();
            Ended::Banned
        } else {
            t.core("owner").remove_member(bob, false).unwrap();
            Ended::Removed
        };
        assert_eq!(t.put_out("bob"), want);
        let code = t.code.clone();
        assert_eq!(t.refusal(&code).as_deref(), Some(want.code()));
        assert!(!t.devices(bob).is_empty());
        assert!(t.c.host.store().membership().recoveries_of(&bob).is_empty());
    }
}

/// G2: the wrong code, one for somebody else's community, a used one.
#[test]
fn g2_only_the_newest_code_of_this_community_opens_it() {
    let mut t = town(1706);
    let other = tempfile::tempdir().unwrap();
    let club = MemCommunity::new(other.path(), "club", 1).unwrap();
    let foreign = club.owner_code().clone();
    let random = RecoveryCode::generate().unwrap();
    for wrong in [foreign, random] {
        let said = t.refusal(&wrong);
        assert_eq!(said.as_deref(), Some("recovery.unknown"));
    }
    t.recover().unwrap();
    t.settle();
    let used = t.code.clone();
    assert_eq!(t.refusal(&used).as_deref(), Some("recovery.used"));
    let next = save(t.core("new"));
    assert_ne!(next.as_bytes(), used.as_bytes());
    assert_eq!(t.refusal(&next), None, "the new one works");
}

/// Replayed, the entry is one everybody has, and it lets nobody in.
#[test]
fn a_replayed_recovery_gives_nobody_anything() {
    let mut t = town(1707);
    let bob = t.id("bob");
    t.recover().unwrap();
    t.settle();
    let m = t.c.host.store().membership();
    let entry = m
        .entries()
        .iter()
        .find(|e| e.entry().kind == pooch_wire::Kind::IDENTITY_RECOVER)
        .unwrap();
    let entry = entry.bytes().to_vec();
    let len = t.c.host.store().len();
    // Later the device it names is removed, so the replay would bring it
    // back if it counted twice.
    t.c.link_device("tablet", "new").unwrap();
    t.settle();
    let first = t.key("new");
    t.remove("tablet", first);
    assert_eq!(t.put_out("new"), Ended::DeviceRemoved);
    t.c.host.store_past_the_door(&entry);
    t.core("carl").receive_unanchored(&entry);
    t.settle();
    assert_eq!(t.devices(bob), [t.key("tablet")]);
    assert!(t.c.host.store().len() > len);
}

/// Two people with the same code: the first one wins on this server, and
/// the second is told.
#[test]
fn the_second_of_two_who_use_the_same_code_is_refused() {
    let mut t = town(1708);
    let (code, dir) = (t.code.clone(), tempfile::tempdir().unwrap());
    // Both have proved it, and neither has handed in anything.
    let mut second = t.proof(&code, dir.path());
    let c = t.c.call(&second, second.ask().unwrap()).unwrap();
    second.answered(c).unwrap();
    t.recover().unwrap();
    t.settle();
    let c = second.hand_in("too late").unwrap();
    let c = t.c.call(&second, c).unwrap();
    let e = second.finish(c).unwrap_err();
    assert_eq!(e.code(), "recovery.used");
    let left = pooch_store::paths::list_communities(dir.path()).unwrap();
    let me = |hex: &String| pooch_store::paths::me_dir(dir.path(), hex).exists();
    assert!(!left.iter().any(me), "nothing is left of the try");
    assert_eq!(t.devices(t.id("new")), [t.key("new")]);
}

/// The answer to the second step gets lost: nobody is left without a code,
/// and trying again finishes it.
#[test]
fn a_recovery_whose_answer_got_lost_can_be_finished() {
    let mut t = town(1709);
    let (code, dir) = (t.code.clone(), t.new.path().to_path_buf());
    let mut r = t.proof(&code, &dir);
    let c = t.c.call(&r, r.ask().unwrap()).unwrap();
    r.answered(c).unwrap();
    // The entry goes out, and then the line is dead: nothing arrives.
    let lost = r.hand_in("new").unwrap();
    let lost = nothing_arrives(&mut t, &r, lost);
    let e = r.finish(lost).unwrap_err();
    assert!(matches!(e, CoreError::Unreachable { .. }), "{e:?}");
    assert!(t.devices(t.id("bob")).contains(&t.key("bob")));

    let r = t.proof(&code, &dir);
    assert!(r.unfinished().is_some());
    let again = r.again().unwrap().unwrap();
    let c = t.c.call(&r, again).unwrap();
    let profile = r.finish(c).unwrap();
    // It is in, and the next code is there to be saved.
    let bob = t.id("bob");
    assert_eq!(t.devices(bob).len(), 1);
    let (mut p, store) = crate::profile::Profile::open(&profile).unwrap();
    assert_eq!(p.config.identity, bob.to_hex());
    p.config.ended = None;
    drop((p, store));
    t.put_out("bob");
}

/// The second step up to where the entry is on disk and handed over, and
/// then the line drops: the server never hears it.
fn nothing_arrives(t: &mut Town, r: &Recovery, mut c: Contact) -> Contact {
    let me = PeerId(pooch_transport_iroh::endpoint_id(&r.transport()));
    let server = t.core("carl").server_peer();
    t.c.host.handle(TransportEvent::PeerUp {
        peer: me,
        inbound: true,
    });
    for _ in 0..10 {
        for o in c.drain().unwrap() {
            let Out::Send { bytes, .. } = o else {
                continue;
            };
            let m = Control::decode(&bytes[1..]).unwrap();
            if matches!(m, Control::RecoverEntry { .. }) {
                let reason = pooch_transport::GoneReason::Closed;
                let gone = TransportEvent::PeerGone { peer: me, reason };
                t.c.host.handle(gone);
                let reason = pooch_transport::GoneReason::Closed;
                c.handle(TransportEvent::PeerGone {
                    peer: server,
                    reason,
                });
                assert!(!c.is_done());
                return c;
            }
            let frame = Frame::new(bytes).unwrap();
            t.c.host.handle(TransportEvent::Frame { from: me, frame });
        }
        for m in heard_by(&mut t.c, me) {
            c.on_control(m);
        }
    }
    panic!("it never got as far as the entry");
}

/// The same on a computer whose device was good all along: that it can sign
/// in must not be taken for the recovery having worked.
#[test]
fn a_lost_recovery_on_a_good_device_isnt_taken_for_done() {
    let mut t = town(1725);
    let owner = t.id("owner");
    t.c.link_device("stolen", "owner").unwrap();
    t.settle();
    let code = t.c.owner_code().clone();
    let dir = t.dir.path().to_path_buf();
    let me = t.c.nodes["owner"].dir.clone();
    t.c.nodes.remove("owner");
    let mut r = t.proof(&code, &dir);
    let c = t.c.call(&r, r.ask().unwrap()).unwrap();
    r.answered(c).unwrap();
    let lost = r.hand_in("x").unwrap();
    let lost = nothing_arrives(&mut t, &r, lost);
    assert!(r.finish(lost).is_err());

    t.c.reopen("owner", &me).unwrap();
    t.settle();
    assert!(t.core("owner").recovery_open().unwrap(), "not there yet");
    assert_eq!(t.core("owner").code_status().unwrap(), CodeStatus::Saved);
    assert_eq!(t.devices(owner).len(), 2);
    t.c.nodes.remove("owner");
    let r = t.proof(&code, &dir);
    let again = r.again().unwrap().unwrap();
    let c = t.c.call(&r, again).unwrap();
    r.finish(c).unwrap();
    t.c.reopen("owner", &me).unwrap();
    assert_eq!(t.put_out("stolen"), Ended::Recovered);
    t.settle();
    assert!(!t.core("owner").recovery_open().unwrap());
    assert_eq!(t.core("owner").code_status().unwrap(), CodeStatus::Waiting);
    assert_eq!(t.devices(owner).len(), 1);
}

/// A server that leads the code to somebody else, or sends rubbish: nothing
/// is signed.
#[test]
fn a_hostile_server_gets_nothing_signed() {
    let t = town(1710);
    let (bob, carl) = (t.id("bob"), t.id("carl"));
    let store = t.c.host.store();
    let community = store.community();
    let server = t.c.nodes["carl"].core.server_peer();
    let key = t.code.key_for(&server.0).public();
    let good = Report::of(store.membership(), bob, &key, vec![bob], PublicKey([1; 32]));
    let good = good.unwrap();
    let carls = store.get(&carl).unwrap().bytes().to_vec();
    let with = |f: &dyn Fn(&mut Report)| {
        let mut r = good.clone();
        f(&mut r);
        r.encode()
    };
    let whole = good.encode();
    let mut damaged = whole.clone();
    damaged[40] ^= 1;
    let cases = [
        ("good", 0, whole.clone(), true),
        ("somebody else", 0, with(&|r| r.identity = carl), false),
        (
            "somebody else, with their entry",
            0,
            with(&|r| (r.identity, r.names_key) = (carl, carls.clone())),
            false,
        ),
        (
            "Bob, with another entry",
            0,
            with(&|r| r.names_key = carls.clone()),
            false,
        ),
        (
            "another community",
            0,
            with(&|r| r.genesis = carls.clone()),
            false,
        ),
        ("damaged", 0, damaged, false),
        ("cut off", 0, whole[..99].to_vec(), false),
        ("empty", 0, Vec::new(), false),
    ];
    let code = t.code.clone();
    for (what, part, bytes, good) in cases {
        let d = tempfile::tempdir().unwrap();
        let mut r = t.proof(&code, d.path());
        let mut c = r.ask().unwrap();
        greet(&mut c, community);
        let last = true;
        c.on_control(Control::RecoverReport { part, last, bytes });
        assert!(c.is_done(), "{what}");
        assert_eq!(r.answered(c).is_ok(), good, "{what}");
        assert_eq!(r.hand_in("x").is_ok(), good, "{what}");
        let written = std::fs::read_dir(d.path()).unwrap().count() > 0;
        assert_eq!(written, good, "{what}");
    }

    // On the second connection it is somebody else all of a sudden, or the
    // server says it is done without an entry: the next code stays.
    let d = tempfile::tempdir().unwrap();
    let mut r = t.proof(&code, d.path());
    let mut c = r.ask().unwrap();
    greet(&mut c, community);
    let part = |part, last, bytes: &[u8]| Control::RecoverReport {
        part,
        last,
        bytes: bytes.to_vec(),
    };
    // Parts in the wrong order, or before the greeting, are no answer.
    c.on_control(part(1, true, &whole));
    assert!(!c.is_done());
    c.on_control(part(0, false, &whole[..50]));
    c.on_control(part(0, false, &whole[..50]));
    c.on_control(part(1, true, &whole[50..]));
    r.answered(c).unwrap();
    let mut c = r.hand_in("x").unwrap();
    greet(&mut c, community);
    // Even one that names the same key: that is public, and anybody can
    // make such an account.
    let mallory = SigningKey::from_seed([66; 32]);
    let whose = IdentityGenesis::Person { recovery: key };
    let copy = crate::entries::identity_genesis(&mallory, community, &[community], whose, 1);
    let as_her = with(&|r| (r.identity, r.names_key) = (copy.id(), copy.bytes().to_vec()));
    c.on_control(part(0, false, &as_her[..50]));
    c.on_control(part(1, true, &as_her[50..]));
    assert!(c.is_done());
    let sent = c.drain().unwrap();
    let entry = |o: &Out| match o {
        Out::Send { bytes, .. } => {
            matches!(
                Control::decode(&bytes[1..]),
                Ok(Control::RecoverEntry { .. })
            )
        }
        _ => false,
    };
    assert!(!sent.iter().any(entry));
    assert_eq!(r.finish(c).unwrap_err().code(), "recovery.garbled");
}

/// Up to the point where the server says what it has.
fn greet(c: &mut Contact, community: EntryId) {
    c.on_control(Control::Level { level: LEVEL });
    c.on_control(Control::Challenge {
        nonce: [1; 32],
        community,
        heads: Vec::new(),
    });
}

/// Nobody there: nothing is signed or written, and the code still works.
#[test]
fn without_the_server_nothing_happens() {
    let mut t = town(1711);
    let code = t.code.clone();
    let mut r = t.proof(&code, t.new.path());
    let c = r.ask().unwrap();
    let e = r.answered(c).unwrap_err();
    assert!(matches!(e, CoreError::Unreachable { .. }), "{e:?}");
    assert!(r.hand_in("x").is_err());
    drop(r);
    assert_eq!(std::fs::read_dir(t.new.path()).unwrap().count(), 0);
    t.recover().unwrap();
}

/// What a stranger can get out of the server, and into it.
#[test]
fn a_stranger_gets_nothing_from_the_server_and_nothing_into_it() {
    let mut t = town(1712);
    let bob = t.id("bob");
    let len = t.c.host.store().len();
    let server = t.core("carl").server_peer();
    let community = t.c.host.store().community();
    let stranger = PeerId([77; 32]);
    let key = t.code.key_for(&server.0);
    let device = SigningKey::from_seed([5; 32]).public();
    // A good entry, but made for another device than the one proven below.
    let code = t.code.clone();
    let heads = t.c.host.store().heads(&community);
    let other = SigningKey::from_seed([6; 32]).public();
    let entry = by_hand(&t, &code, bob, other, 7, heads);
    let send = |t: &mut Town, c: Control| {
        let frame = Frame::new(c.to_frame()).unwrap();
        let from = stranger;
        t.c.host.handle(TransportEvent::Frame { from, frame });
    };
    let heard = |t: &mut Town| -> Vec<Control> {
        let outs = t.c.host.drain().unwrap();
        outs.into_iter()
            .filter_map(|o| match o {
                Out::Send { to, bytes } if to == stranger => {
                    assert_eq!(bytes[0], CH_CONTROL);
                    Some(Control::decode(&bytes[1..]).unwrap())
                }
                _ => None,
            })
            .collect()
    };
    let up = |t: &mut Town| {
        t.c.host.handle(TransportEvent::PeerUp {
            peer: stranger,
            inbound: true,
        });
        send(t, Control::Level { level: LEVEL });
    };
    let nonce_of = |said: &[Control]| {
        said.iter().find_map(|c| match c {
            Control::Challenge { nonce, .. } => Some(*nonce),
            _ => None,
        })
    };
    let refused = |said: &[Control]| {
        said.iter().find_map(|c| match c {
            Control::Refused { code, .. } => Some(code.clone()),
            _ => None,
        })
    };

    // The entry without a proof: not even looked at.
    up(&mut t);
    let nonce = nonce_of(&heard(&mut t)).unwrap();
    let hand_in = Control::RecoverEntry {
        entry: entry.clone(),
    };
    send(&mut t, hand_in.clone());
    assert!(t.c.host.store().len() == len);
    let _ = heard(&mut t);

    // A proof made for another connection, or for another device.
    let proof = |nonce: &[u8; 32], signed: &PublicKey, sent: PublicKey| {
        let t = recover_transcript(&community, &server.0, &stranger.0, nonce, signed);
        Control::Recover {
            key: key.public(),
            device: sent,
            invite: None,
            sig: key.sign(&t),
        }
    };
    for bad in [
        proof(&[0; 32], &device, device),
        proof(&nonce, &PublicKey([3; 32]), device),
    ] {
        t.c.host.handle(TransportEvent::PeerGone {
            peer: stranger,
            reason: pooch_transport::GoneReason::Closed,
        });
        up(&mut t);
        let now = nonce_of(&heard(&mut t)).unwrap();
        let bad = match bad {
            // The nonce is new each time.
            Control::Recover { sig, .. } => Control::Recover {
                key: key.public(),
                device,
                invite: None,
                sig,
            },
            other => other,
        };
        assert_ne!(now, nonce);
        send(&mut t, bad);
        let said = heard(&mut t);
        assert_eq!(refused(&said).as_deref(), Some("recovery.bad_signature"));
        assert_eq!(said.len(), 1, "no report: {said:?}");
    }

    // A good proof, and then the entry for another device.
    t.c.host.handle(TransportEvent::PeerGone {
        peer: stranger,
        reason: pooch_transport::GoneReason::Closed,
    });
    up(&mut t);
    let now = nonce_of(&heard(&mut t)).unwrap();
    send(&mut t, proof(&now, &device, device));
    let said = heard(&mut t);
    assert!(matches!(said[0], Control::RecoverReport { .. }));
    send(&mut t, hand_in);
    let said = heard(&mut t);
    assert_eq!(refused(&said).as_deref(), Some("recovery.not_accepted"));
    assert_eq!(t.c.host.store().len(), len, "nothing was stored");
    assert!(t.devices(bob).contains(&t.key("bob")));
}

/// The server moves: members hear where to, and nobody else who happens to
/// be connected.
#[test]
fn only_members_hear_the_servers_addresses() {
    use pooch_invite::{IrohDial, TransportDial};
    let mut t = town(1712);
    let stranger = PeerId([77; 32]);
    t.c.host.handle(TransportEvent::PeerUp {
        peer: stranger,
        inbound: true,
    });
    let from = stranger;
    let hello = Control::Level { level: LEVEL }.to_frame();
    let frame = Frame::new(hello).unwrap();
    t.c.host.handle(TransportEvent::Frame { from, frame });
    let _ = t.c.host.drain().unwrap();

    t.c.host.set_dials(vec![TransportDial::Iroh(IrohDial {
        endpoint: [9; 32],
        relays: vec!["http://81.2.3.4:20001".into()],
        direct: vec!["81.2.3.4:20002".parse().unwrap()],
    })]);
    let told: Vec<PeerId> =
        t.c.host
            .drain()
            .unwrap()
            .into_iter()
            .filter_map(|o| match o {
                Out::Send { to, bytes } if bytes[0] == CH_CONTROL => {
                    let c = Control::decode(&bytes[1..]).unwrap();
                    matches!(c, Control::Addresses { .. }).then_some(to)
                }
                _ => None,
            })
            .collect();
    assert!(!told.contains(&stranger), "{told:?}");
    assert!(told.len() >= 3, "the owner, Bob and Carl: {told:?}");
}

/// The owner, who has an agent, is locked out and comes back as the owner.
#[test]
fn g7_an_owner_with_an_agent_recovers_and_owns_both() {
    let mut t = town(1713);
    let owner = t.id("owner");
    let link = t.c.invite(None).unwrap();
    t.c.join("robo", &link, Some(owner)).unwrap();
    t.settle();
    let robo = t.id("robo");
    t.core("owner").certify_agent(robo, "Robo").unwrap();
    t.settle();
    t.say("robo", "beep");
    t.c.link_device("stolen", "owner").unwrap();
    t.settle();
    let laptop = t.key("owner");
    t.remove("stolen", laptop);
    assert_eq!(t.put_out("owner"), Ended::DeviceRemoved);

    let code = t.c.owner_code().clone();
    let dir = t.new.path().to_path_buf();
    let mut seen = None;
    t.c.recover("new", &dir, &code, |l| {
        seen = Some(l.clone());
    })
    .unwrap();
    assert_eq!(t.put_out("stolen"), Ended::Recovered);
    t.settle();
    let seen = seen.unwrap();
    assert_eq!(seen.role, Some(Role::Owner));
    assert_eq!(seen.devices.len(), 1);
    let kept: Vec<&str> = seen.changes.iter().map(|d| d.what.as_str()).collect();
    assert!(kept.iter().any(|w| w.contains("Robo")), "{kept:?}");

    t.say("robo", "still beeping");
    assert!(t.sees("carl", "still beeping"));
    let carl = t.id("carl");
    t.core("new").set_role(carl, Role::Admin).unwrap();
    t.settle();
    let state = t.core("carl").store().membership().state();
    assert_eq!(state.role(&carl), Some(Role::Admin));
    assert_eq!(state.role(&owner), Some(Role::Owner));

    // The owner rule holds for the new code as well.
    let e = t.c.invite(None).unwrap_err();
    assert_eq!(e.code(), crate::host::SAVE_CODE_FIRST);
    save(t.core("new"));
    t.settle();
    t.c.run_until(MAX, |c| !c.host.owner_code_missing())
        .unwrap();
    t.c.invite(None).unwrap();
}

/// The person sees beforehand what their devices did, latest first, and all
/// of it stays. Afterwards they undo it like anything else, with the role
/// they have then.
#[test]
fn what_a_thief_did_is_shown_and_undone_by_ordinary_means() {
    let mut t = town(1714);
    let (bob, carl) = (t.id("bob"), t.id("carl"));
    t.core("owner").set_role(bob, Role::Admin).unwrap();
    t.settle();
    let honest = t.core("bob").create_channel("honest", false).unwrap();
    t.settle();
    let link = t.c.invite(None).unwrap();
    t.c.join("dora", &link, None).unwrap();
    t.settle();
    let dora = t.id("dora");
    // The thief.
    t.core("phone").set_role(carl, Role::Mod).unwrap();
    t.settle();
    t.core("phone").rename_channel(honest, "mine-now").unwrap();
    t.settle();
    let with = crate::moderation::BanWith::default();
    t.core("phone").ban_member(dora, with).unwrap();
    t.settle();
    assert_eq!(t.put_out("dora"), Ended::Banned);

    let (code, dir) = (t.code.clone(), t.new.path().to_path_buf());
    let mut seen = Vec::new();
    t.c.recover("new", &dir, &code, |l| {
        seen = l.changes.clone();
    })
    .unwrap();
    t.settle();
    let whats: Vec<&str> = seen.iter().map(|c| c.what.as_str()).collect();
    let at = |w: &str| whats.iter().position(|x| x.contains(w));
    let order = [at("banned"), at("#mine-now"), at("a moderator")];
    assert!(order.iter().all(Option::is_some), "{whats:?}");
    assert!(seen.windows(2).all(|w| w[0].when >= w[1].when));
    assert!(seen.iter().any(|c| c.what == "made the channel #honest"));
    // (Found in the real app: "renamed #mine-now to #mine-now".)
    let rename = "renamed #honest to #mine-now";
    assert!(seen.iter().any(|c| c.what == rename), "{whats:?}");
    let (laptop, phone) = (&seen[seen.len() - 1].by, &seen[order[0].unwrap()].by);
    assert_ne!(laptop, phone, "it says which device");

    // All of it stands: a recovery decides about devices.
    let state = t.core("carl").store().membership().state();
    assert!(state.is_banned(&dora));
    assert_eq!(state.role(&carl), Some(Role::Mod));
    assert_eq!(state.role(&bob), Some(Role::Admin));

    // The same list from his own log, with what he can do about it.
    let mine = t.core("new").my_changes();
    let same: Vec<_> = mine.iter().map(|(c, _)| c.clone()).collect();
    assert_eq!(same, seen);
    for (c, undo) in &mine {
        let can = ["banned", "#mine-now", "a moderator"];
        if can.iter().any(|w| c.what.contains(w)) {
            assert_eq!(*undo, Undo::Can, "{}", c.what);
            t.core("new").undo(&c.id).unwrap();
            t.settle();
        }
        if c.what.starts_with("made the channel") {
            assert!(matches!(undo, Undo::Never(w) if w.contains("Rename")));
            assert!(t.core("new").undo(&c.id).is_err());
        }
        if c.what.contains("device-") {
            assert!(matches!(undo, Undo::Never(_)), "{}", c.what);
        }
    }
    let state = t.core("carl").store().membership().state();
    assert!(!state.is_banned(&dora));
    assert_eq!(state.role(&carl), Some(Role::Member));
    assert!(t.core("carl").channel("honest").is_ok(), "its name again");
    let mine = t.core("new").my_changes();
    let still = mine.iter().filter(|(_, u)| *u == Undo::Can);
    let still: Vec<&str> = still.map(|(c, _)| c.what.as_str()).collect();
    // His own undoing could be undone in turn; what was undone can't.
    assert!(!still.iter().any(|w| w.starts_with("banned")), "{still:?}");

    // Without the role there's nothing to be done, and it says why.
    t.core("owner").set_role(bob, Role::Member).unwrap();
    t.settle();
    let mine = t.core("new").my_changes();
    let ban = mine.iter().find(|(c, _)| c.what.starts_with("lifted"));
    let (ban, undo) = ban.unwrap().clone();
    assert!(matches!(undo, Undo::NotYou(_)), "{undo:?}");
    assert!(t.core("new").undo(&ban.id).is_err());
}

/// On a computer that is in the community: the same device goes on, or
/// comes back if it was removed.
#[test]
fn a_removed_laptop_can_be_the_one_that_recovers() {
    let mut t = town(1716);
    let owner = t.id("owner");
    t.c.link_device("stolen", "owner").unwrap();
    t.settle();
    t.say("carl", "before");
    let laptop = t.key("owner");
    t.remove("stolen", laptop);
    assert_eq!(t.put_out("owner"), Ended::DeviceRemoved);
    // The program is closed: a recovery needs the profile for itself.
    let code = t.c.owner_code().clone();
    let dir = t.dir.path().to_path_buf();
    let busy = Recovery::new(&dir, t.c.address().unwrap(), &code);
    assert!(busy.is_err(), "it is open");
    drop(busy);
    t.c.nodes.remove("owner");
    t.c.recover("owner", &dir, &code, |l| {
        assert_eq!(l.devices.len(), 1, "only the stolen one goes");
    })
    .unwrap();
    assert_eq!(t.put_out("stolen"), Ended::Recovered);
    t.settle();
    assert_eq!(t.devices(owner), [laptop]);
    assert!(t.sees("owner", "before"), "what it had is still there");
    let late = t.say("carl", "after");
    assert!(t.core("owner").open_entry(&late).is_some());
    t.say("owner", "back");
    assert!(t.sees("carl", "back"));
}

#[test]
fn an_owner_cant_invite_before_saving_the_code() {
    let dir = tempfile::tempdir().unwrap();
    let mut c =
        MemCommunity::with_owner_code(dir.path(), "pack", 1717, OwnerCode::Waiting).unwrap();
    let e = c.invite(None).unwrap_err();
    assert_eq!(e.code(), "invite.save_code_first");
    assert!(e.action().contains("pooch recovery save"), "{}", e.action());
    // Asking the server from the owner's app is no way round it.
    c.node("owner").unwrap().core.request_invite(3600, None);
    c.run_until(MAX, |c| c.nodes["owner"].core.invite_result().is_some())
        .unwrap();
    let r = c.nodes["owner"].core.invite_result();
    let e = r.unwrap().as_ref().unwrap_err();
    assert_eq!(e.code(), "invite.save_code_first");
    assert_eq!(c.host.open_invites(), 0);

    // Not without having it, and not by going without.
    let core = &mut c.node("owner").unwrap().core;
    assert!(core.skip_code().unwrap_err().to_string().contains("owner"));
    let text = core.code_to_save().unwrap().text();
    let (a, b) = (text.group(1).to_string(), text.group(2).to_string());
    for wrong in [
        vec![(1, a.as_str())],
        vec![(1, a.as_str()), (1, a.as_str())],
        vec![(1, a.as_str()), (3, "0000")],
        vec![],
    ] {
        assert!(core.confirm_code(&wrong).is_err());
        assert_eq!(core.code_status().unwrap(), CodeStatus::Waiting);
    }
    // Saved while the server is away: it hears of it later, once.
    c.cut("owner").unwrap();
    c.run_until(MAX, |c| *c.nodes["owner"].core.auth() == AuthState::Offline)
        .unwrap();
    let core = &mut c.node("owner").unwrap().core;
    core.confirm_code(&[(1, &a), (2, &b)]).unwrap();
    assert_eq!(core.code_status().unwrap(), CodeStatus::Saved);
    assert!(c.invite(None).is_err());
    c.reconnect("owner");
    c.run_until(MAX, |c| !c.host.owner_code_missing()).unwrap();
    let link = c.invite(None).unwrap();
    c.restart_host().unwrap();
    assert!(!c.host.owner_code_missing(), "it remembers");
    c.join("bob", &link, None).unwrap();

    // Nobody else's word counts, and everyone else may skip it.
    let bob = &mut c.node("bob").unwrap().core;
    assert_eq!(bob.code_status().unwrap(), CodeStatus::Waiting);
    bob.skip_code().unwrap();
    assert_eq!(bob.code_status().unwrap(), CodeStatus::Skipped);
    assert!(bob.code_to_save().is_err() && bob.confirm_code(&[]).is_err());
    c.restart("bob").unwrap();
    let bob = &mut c.node("bob").unwrap().core;
    assert_eq!(bob.code_status().unwrap(), CodeStatus::Skipped);
}

/// `pooch recovery save` ends right after this. It must not hang up before
/// the server has heard it, or no invite link appears where the owner waits
/// for one.
#[test]
fn a_command_can_wait_until_the_server_knows_that_the_code_is_saved() {
    let heard_in_time = |c: &mut MemCommunity| {
        c.run_until(MAX, |c| {
            let heard = c.nodes["owner"].core.code_heard();
            assert!(!heard || !c.host.owner_code_missing(), "too early");
            heard
        })
        .unwrap();
    };
    for offline in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let mut c =
            MemCommunity::with_owner_code(dir.path(), "pack", 1748, OwnerCode::Waiting).unwrap();
        c.run_until(MAX, |c| c.nodes["owner"].core.code_heard())
            .unwrap();
        c.net.set_faults(pooch_transport_mem::Faults {
            min_delay: 3,
            max_delay: 3,
            ..pooch_transport_mem::Faults::NONE
        });
        if offline {
            c.cut("owner").unwrap();
            c.run_until(MAX, |c| *c.nodes["owner"].core.auth() == AuthState::Offline)
                .unwrap();
        }
        let core = &mut c.node("owner").unwrap().core;
        let text = core.code_to_save().unwrap().text();
        core.confirm_code(&[(1, text.group(1)), (2, text.group(2))])
            .unwrap();
        assert!(!core.code_heard());
        if offline {
            for _ in 0..50 {
                c.step().unwrap();
            }
            assert!(!c.nodes["owner"].core.code_heard());
            c.reconnect("owner");
        }
        heard_in_time(&mut c);
    }
}

/// The word of somebody who isn't the owner, or about an old code.
#[test]
fn the_server_takes_only_the_owners_word_that_the_code_is_saved() {
    let mut t = town(1718);
    let code = t.c.owner_code().clone();
    let dir = t.new.path().to_path_buf();
    t.c.recover("new", &dir, &code, |_| ()).unwrap();
    t.settle();
    let server = t.core("carl").server_peer();
    let next = t.core("new").code_to_save().unwrap();
    let old = Control::CodeSaved {
        key: code.key_for(&server.0).public(),
    };
    let new = Control::CodeSaved {
        key: next.key_for(&server.0).public(),
    };
    t.core("carl").send_control(&new);
    t.core("new").send_control(&old);
    t.settle();
    for _ in 0..50 {
        t.c.step().unwrap();
    }
    assert!(t.c.host.owner_code_missing());
    t.core("new").send_control(&new);
    t.c.run_until(MAX, |c| !c.host.owner_code_missing())
        .unwrap();
}

/// An app that says no level, or a lower one, can't read what is in the
/// community, and would go on trusting devices that are out, or doesn't
/// even understand the server (level 1: it would hang up and dial again
/// for ever, and blame the network; before level 5 a server was an admin, so
/// it would judge the same entries by other rules). It is told to update and
/// gets nothing else.
#[test]
fn an_app_that_is_too_old_is_asked_to_update() {
    assert_eq!(LEVEL, crate::profile::VERSION, "they are raised together");
    let mut t = town(1726);
    let bob = t.id("bob");
    let device = {
        let p = t.c.nodes["bob"].core.profile();
        SigningKey::from_seed(p.keys().unwrap().device)
    };
    let server = t.core("bob").server_peer();
    let community = t.c.host.store().community();
    t.c.nodes.remove("bob");
    // Bob's old app, by hand.
    let me = PeerId([78; 32]);
    let c = &mut t.c;
    let levels = [None, Some(1), Some(2), Some(LEVEL - 1), Some(LEVEL)];
    for level in levels {
        let old = level != Some(LEVEL);
        c.host.handle(TransportEvent::PeerGone {
            peer: me,
            reason: pooch_transport::GoneReason::Closed,
        });
        c.host.handle(TransportEvent::PeerUp {
            peer: me,
            inbound: true,
        });
        let nonce = heard_by(c, me).iter().find_map(|c| match c {
            Control::Challenge { nonce, .. } => Some(*nonce),
            _ => None,
        });
        let sig = device_auth_transcript(&community, &server.0, &me.0, &nonce.unwrap(), &bob);
        let auth = Control::DeviceAuth {
            identity: bob,
            device: device.public(),
            sig: device.sign(&sig),
        };
        let level = level.map(|level| Control::Level { level });
        for m in level.into_iter().chain([auth]) {
            let frame = Frame::new(m.to_frame()).unwrap();
            c.host.handle(TransportEvent::Frame { from: me, frame });
        }
        let said = heard_by(c, me);
        if old {
            let [Control::Refused { code, message }] = &said[..] else {
                panic!("{said:?}");
            };
            assert_eq!(code, "app.too_old");
            assert!(message.contains("Update Pooch"), "{message}");
        } else {
            let welcome = |c: &Control| matches!(c, Control::Welcome { .. });
            assert!(said.iter().any(welcome), "updated");
        }
    }
}

/// A person can't get in as something that needs no code.
#[test]
fn nobody_joins_as_a_server() {
    let mut t = town(1719);
    let link = t.c.invite(None).unwrap();
    let people = t.people();
    let invite = pooch_invite::Invite::from_link(&link).unwrap();
    let c = t.c.host.store().community();
    let server = t.core("carl").server_peer();
    let key = SigningKey::from_seed([83; 32]);
    let me = PeerId([84; 32]);
    t.c.host.handle(TransportEvent::PeerUp {
        peer: me,
        inbound: true,
    });
    let nonce = heard_by(&mut t.c, me).iter().find_map(|c| match c {
        Control::Challenge { nonce, .. } => Some(*nonce),
        _ => None,
    });
    let g = crate::entries::identity_genesis(&key, c, &[c], IdentityGenesis::Server, 1);
    let config = pooch_group::Config::default();
    let mut engine = pooch_group::Engine::new(c, g.id(), &key, config).unwrap();
    let kp = crate::group::joiner_key_package(&mut engine, &key, &g, 1).unwrap();
    let transcript = pooch_invite::JoinTranscript {
        community: c,
        host_peer: server.0,
        joiner_peer: me.0,
        challenge: nonce.unwrap(),
        identity_genesis: g.bytes(),
        key_package: kp.bytes(),
    };
    let join = Control::Join {
        invite_id: invite.secret.id(),
        proof: pooch_invite::join_proof(&invite.secret, &transcript),
        identity_genesis: g.bytes().to_vec(),
        key_package: kp.bytes().to_vec(),
    };
    for m in [Control::Level { level: LEVEL }, join] {
        let frame = Frame::new(m.to_frame()).unwrap();
        t.c.host.handle(TransportEvent::Frame { from: me, frame });
    }
    let said = heard_by(&mut t.c, me);
    let [Control::Refused { code, .. }] = &said[..] else {
        panic!("{said:?}");
    };
    assert_eq!(code, "join.garbled");
    assert_eq!(t.people(), people);
}

fn heard_by(c: &mut MemCommunity, who: PeerId) -> Vec<Control> {
    let outs = c.host.drain().unwrap();
    outs.into_iter()
        .filter_map(|o| match o {
            Out::Send { to, bytes } if to == who && bytes[0] == CH_CONTROL => {
                Some(Control::decode(&bytes[1..]).unwrap())
            }
            _ => None,
        })
        .collect()
}

/// The other way round: a server that says no level is too old. Nothing is
/// sent to it that it can't read.
#[test]
fn a_server_that_is_too_old_is_named_as_the_one_to_update() {
    let mut t = town(1727);
    let link = t.c.invite(None).unwrap();
    let invite = pooch_invite::Invite::from_link(&link).unwrap();
    let info = crate::setup::server_info_from(invite.iroh().unwrap(), &PublicKey([0; 32]));
    let server = t.core("carl").server_peer();
    let community = t.c.host.store().community();
    let challenge = Control::Challenge {
        nonce: [1; 32],
        community,
        heads: vec![community],
    };
    let mut join = crate::member::Enroll::new(
        crate::member::EnrollMode::Join {
            invite,
            agent_of: None,
        },
        SigningKey::from_seed([81; 32]),
        PeerId([82; 32]),
        crate::setup::dial_info(&info).unwrap(),
    );
    join.handle(TransportEvent::Frame {
        from: server,
        frame: Frame::new(challenge.to_frame()).unwrap(),
    });
    let e = join.result().unwrap().unwrap_err();
    assert_eq!(e.code(), "host.too_old");
    assert!(join.drain().unwrap().is_empty());

    let code = t.code.clone();
    let mut r = t.proof(&code, t.new.path());
    let mut c = r.ask().unwrap();
    c.on_control(challenge);
    assert!(c.drain().unwrap().is_empty());
    assert_eq!(r.answered(c).unwrap_err().code(), "host.too_old");
}

/// G2, for a code that was used or replaced: whoever finds the old paper
/// can make a recovery that hides that. By the rules alone it would count
/// (`gap_a_used_code_…` in `pooch-identity`), so the server doesn't take it,
/// from anybody.
#[test]
fn g2_a_used_code_cant_be_passed_to_the_server_by_a_member() {
    for (seed, replaced) in [(1728, true), (1729, false)] {
        let mut t = town(seed);
        let bob = t.id("bob");
        let old = t.code.clone();
        if replaced {
            t.core("bob").replace_code(&old).unwrap();
        } else {
            t.recover().unwrap();
        }
        t.settle();
        let before = t.devices(bob);
        let thief = SigningKey::from_seed([99; 32]).public();
        let forged = by_hand(&t, &old, bob, thief, 150, vec![bob]);
        // It holds for whoever has only the entries …
        t.core("carl").receive_unanchored(&forged);
        let m = t.core("carl").store().membership();
        let there = m.devices_of(&bob);
        assert!(
            there.iter().any(|(k, _)| *k == thief),
            "the forgery is good"
        );
        // … but Carl's app can't get it to the server.
        t.steps();
        let id = SignedEntry::decode(&forged).unwrap().id();
        assert!(!t.c.host.store().contains(&id));
        assert_eq!(t.devices(bob), before);
        assert!(!t.core("owner").store().contains(&id));
    }
}

/// A recovery by a modified app, which has seen `parents`.
fn by_hand(
    t: &Town,
    code: &RecoveryCode,
    of: IdentityId,
    device: PublicKey,
    next: u8,
    parents: Vec<EntryId>,
) -> Vec<u8> {
    let c = t.c.host.store().community();
    let server = t.c.nodes["carl"].core.server_peer();
    let body = pooch_wire::body::IdentityRecover {
        next: SigningKey::from_seed([next; 32]).public(),
        devices: Some(vec![device]),
    };
    let key = code.key_for(&server.0);
    let e = crate::recovery::recover_entry(c, of, &key, parents, body);
    e.bytes().to_vec()
}

/// G1 against a member who puts Bob's public recovery key into the first
/// entry of an identity of their own: Bob's code leads to Bob.
#[test]
fn g1_a_copy_of_the_public_key_doesnt_get_in_the_way() {
    let mut t = town(1730);
    let bob = t.id("bob");
    let server = t.core("carl").server_peer();
    let key = t.code.key_for(&server.0).public();
    let c = t.c.host.store().community();
    // Until one of them would be found first by ID (Bob's is random).
    let mut smaller = false;
    for n in 0u32.. {
        let mut seed = [100; 32];
        seed[..4].copy_from_slice(&n.to_be_bytes());
        let k = SigningKey::from_seed(seed);
        let whose = IdentityGenesis::Person { recovery: key };
        let g = crate::entries::identity_genesis(&k, c, &[c], whose, 1);
        if g.id() < bob || n < 10 {
            smaller |= g.id() < bob;
            t.c.host.store_past_the_door(g.bytes());
        }
        if smaller && n >= 10 {
            break;
        }
    }
    t.recover().unwrap();
    assert_eq!(t.id("new"), bob);
}

/// Two who proved the same code before either handed in anything.
#[test]
fn of_two_who_proved_the_code_the_server_takes_one() {
    let mut t = town(1731);
    let bob = t.id("bob");
    let server = t.core("carl").server_peer();
    let community = t.c.host.store().community();
    let key = t.code.key_for(&server.0);
    let peers = [PeerId([71; 32]), PeerId([72; 32])];
    let devices = [51, 52].map(|n| SigningKey::from_seed([n; 32]).public());
    let send = |t: &mut Town, from: PeerId, m: Control| {
        let frame = Frame::new(m.to_frame()).unwrap();
        t.c.host.handle(TransportEvent::Frame { from, frame });
    };
    for (peer, device) in peers.into_iter().zip(devices) {
        t.c.host.handle(TransportEvent::PeerUp {
            peer,
            inbound: true,
        });
        let nonce = heard_by(&mut t.c, peer).iter().find_map(|c| match c {
            Control::Challenge { nonce, .. } => Some(*nonce),
            _ => None,
        });
        let tr = recover_transcript(&community, &server.0, &peer.0, &nonce.unwrap(), &device);
        send(&mut t, peer, Control::Level { level: LEVEL });
        let hello = Control::Recover {
            key: key.public(),
            device,
            invite: None,
            sig: key.sign(&tr),
        };
        send(&mut t, peer, hello);
    }
    let code = t.code.clone();
    let heads = t.c.host.store().heads(&community);
    for n in [0, 1] {
        let entry = by_hand(&t, &code, bob, devices[n], 160 + n as u8, heads.clone());
        send(&mut t, peers[n], Control::RecoverEntry { entry });
    }
    let outs = t.c.host.drain().unwrap();
    let answer = |peer: PeerId| {
        let mut to = outs.iter().filter_map(|o| match o {
            Out::Send { to, bytes } if *to == peer && bytes[0] == CH_CONTROL => {
                Some(Control::decode(&bytes[1..]).unwrap())
            }
            _ => None,
        });
        to.find_map(|c| match c {
            Control::Refused { code, .. } => Some(code),
            _ => None,
        })
    };
    assert_eq!(answer(peers[0]), None);
    // The slower one's session ended when the other entry came in.
    assert_eq!(answer(peers[1]).as_deref(), Some("recovery.used"));
    assert_eq!(t.devices(bob), [devices[0]]);
}

/// Replacing needs the old code, leaves the devices alone, and the old one
/// is worth nothing afterwards, not even to a thief who has a device too.
#[test]
fn replacing_the_code_needs_the_old_one() {
    let mut t = town(1720);
    let bob = t.id("bob");
    let before = t.devices(bob);
    let random = RecoveryCode::generate().unwrap();
    let e = t.core("bob").replace_code(&random).unwrap_err();
    assert!(e.to_string().contains("isn't your current"), "{e}");
    // Not without the server, which has to know which one was first.
    t.cut("bob");
    let old = t.code.clone();
    let e = t.core("bob").replace_code(&old).unwrap_err();
    assert!(e.to_string().contains("while you're connected"), "{e}");
    t.c.reconnect("bob");
    t.settle();
    // On the phone, which never saw it.
    assert_eq!(
        t.core("phone").code_status().unwrap(),
        CodeStatus::Elsewhere
    );
    let old = t.code.clone();
    t.core("phone").replace_code(&old).unwrap();
    t.settle();
    assert_eq!(t.core("phone").code_status().unwrap(), CodeStatus::Waiting);
    assert_eq!(t.core("bob").code_status().unwrap(), CodeStatus::Elsewhere);
    assert_eq!(t.devices(bob), before);
    assert_eq!(t.refusal(&old).as_deref(), Some("recovery.used"));
    assert!(t.core("bob").replace_code(&old).is_err());
    t.code = save(t.core("phone"));
    t.recover().unwrap();
    t.settle();
    assert_eq!(t.devices(bob), [t.key("new")]);
}

fn files(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
    for e in std::fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if p.is_dir() {
            files(&p, out);
        } else {
            out.push(p);
        }
    }
}

/// Where `code` is under `dir`, in any form.
fn found(dir: &Path, code: &RecoveryCode, seeds: &[[u8; 32]]) -> Vec<String> {
    let text = code.text();
    let plain = text.as_str().replace('-', "");
    let mut forms: Vec<Vec<u8>> = vec![
        code.as_bytes().to_vec(),
        pooch_crypto::to_hex(code.as_bytes()).into_bytes(),
        text.as_str().as_bytes().to_vec(),
        plain.to_lowercase().into_bytes(),
        plain.into_bytes(),
    ];
    forms.extend(seeds.iter().map(|s| s.to_vec()));
    forms.extend(seeds.iter().map(|s| pooch_crypto::to_hex(s).into_bytes()));
    let mut all = Vec::new();
    files(dir, &mut all);
    assert!(all.len() > 3, "looking in the right place");
    let hit = |p: &std::path::PathBuf| {
        // A lock that is held can't be read on Windows, and is empty.
        let b = std::fs::read(p).unwrap_or_default();
        forms
            .iter()
            .any(|f| b.windows(f.len()).any(|w| w == &f[..]))
    };
    all.iter()
        .filter(|p| hit(p))
        .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
        .collect()
}

/// Once saved, the code and the key made from it are nowhere in the data
/// folders, neither of the person's computer nor of the server's; also not
/// after using one.
#[test]
fn a_saved_code_is_nowhere_on_disk() {
    let mut t = town(1721);
    let server = t.core("bob").server_peer();
    // The seed isn't handed out, so derived here as the crate does it.
    let seed = |c: &RecoveryCode| {
        let material = [&c.as_bytes()[..], &server.0[..]].concat();
        let s = pooch_crypto::derive_key("pooch recovery key v1", &material);
        assert_eq!(
            SigningKey::from_seed(s).public(),
            c.key_for(&server.0).public()
        );
        s
    };
    let carl = t.core("carl").code_to_save().unwrap();
    let there = found(t.dir.path(), &carl, &[seed(&carl)]);
    assert_eq!(there, [FILE], "the search finds one that waits");
    let bob = t.code.clone();
    let owner = t.c.owner_code().clone();
    for c in [&bob, &owner] {
        assert_eq!(found(t.dir.path(), c, &[seed(c)]), [""; 0]);
    }

    t.recover().unwrap();
    t.settle();
    let next = t.core("new").code_to_save().unwrap();
    assert_eq!(found(t.new.path(), &next, &[seed(&next)]), [FILE]);
    let next = save(t.core("new"));
    t.settle();
    for (dir, c) in [
        (t.dir.path(), &bob),
        (t.new.path(), &bob),
        (t.dir.path(), &next),
        (t.new.path(), &next),
    ] {
        assert_eq!(found(dir, c, &[seed(c)]), [""; 0]);
    }
}

/// Spike 14: somebody Carl had checked isn't silently "checked" any more.
#[test]
fn a_checked_person_who_recovers_has_to_be_checked_again() {
    let mut t = town(1722);
    let bob = t.id("bob");
    t.core("carl").set_check(bob, Some(true)).unwrap();
    assert!(t.core("carl").checks().matched(&bob));
    // Replacing a code is no change of devices.
    let old = t.code.clone();
    t.core("bob").replace_code(&old).unwrap();
    t.settle();
    t.code = save(t.core("bob"));
    assert!(t.core("carl").checks().matched(&bob));

    t.recover().unwrap();
    t.settle();
    for _ in 0..2 {
        let checks = t.core("carl").checks();
        assert!(!checks.matched(&bob) && checks.get(&bob).is_none());
        assert!(checks.changed(&bob));
        t.c.restart("carl").unwrap();
        t.settle();
    }
    t.core("carl").set_check(bob, Some(true)).unwrap();
    assert!(t.core("carl").checks().matched(&bob));
    assert!(!t.core("carl").checks().changed(&bob));
    t.c.restart("carl").unwrap();
    assert!(t.core("carl").checks().matched(&bob));
}

/// Spike 16: an old device that hears of it says how it went, and the one
/// that did it has nothing to ask.
#[test]
fn the_persons_devices_are_told_that_the_code_was_used() {
    let mut t = town(1723);
    t.cut("bob");
    t.recover().unwrap();
    t.steps();
    assert_eq!(t.core("new").device_news(), [], "its own doing");
    let mine = t.core("new").my_devices();
    assert_eq!(mine.len(), 1);
    assert!(mine[0].recovered.is_some() && mine[0].added.is_none());
    // Handed the membership log past the server, as another member could.
    t.hand_all("bob");
    t.steps();
    let news = t.core("bob").device_news();
    let phone = t.key("phone");
    let new = t.key("new");
    let of = |k| news.iter().find(|n| n.device.key == k);
    let gone = of(phone).expect("the phone is out");
    assert!(gone.by_code && gone.removed_by.is_none(), "{gone:?}");
    let came = of(new).expect("a device it doesn't know");
    assert!(came.by_code && came.added_by.is_none(), "{came:?}");
    t.c.reconnect("bob");
    assert_eq!(t.put_out("bob"), Ended::Recovered);
    let AuthState::Refused { message, .. } = t.core("bob").auth().clone() else {
        panic!("it doesn't know");
    };
    assert!(message.contains("somebody else has your code"), "{message}");
}

/// The gap of spike 15, for whoever has a code: with the entries a thief
/// kept back, the phone takes the laptop out with it. The code still wins.
#[test]
fn a_stolen_device_with_a_code_ends_with_the_person_back_in() {
    let mut t = town(1724);
    let bob = t.id("bob");
    let (laptop, phone) = (t.key("bob"), t.key("phone"));
    t.cut("phone");
    let out = Body::DeviceRemove(DeviceChange { device: laptop });
    let out = t.core("phone").sign_and_add(None, &out).unwrap();
    let kept_back = t.core("phone").store().get(&out).unwrap().bytes().to_vec();
    t.remove("bob", phone);
    t.steps();
    // A server that lets anything through, or one from before it asked.
    t.c.host.store_past_the_door(&kept_back);
    assert_eq!(t.put_out("bob"), Ended::DeviceRemoved);
    assert_eq!(t.devices(bob), []);
    t.recover().unwrap();
    t.steps();
    assert_eq!(t.devices(bob), [t.key("new")]);
}

/// What happened to people here, as `who` sees it.
fn lines(t: &Town, who: &str) -> Vec<pooch_auth::PeopleEvent> {
    t.c.nodes[who].core.store().membership().people_events()
}

/// Members see that a code was used in the log, and aren't told: no line in
/// the channel, and none about Bob joining a second time.
#[test]
fn a_recovery_makes_no_line_about_people() {
    let mut t = town(1732);
    let bob = t.id("bob");
    t.core("owner").set_role(bob, Role::Mod).unwrap();
    t.settle();
    let before = lines(&t, "carl");
    assert!(before.iter().any(|l| l.who == bob), "he has some");
    t.recover().unwrap();
    t.settle();
    let old = save(t.core("new"));
    t.core("new").replace_code(&old).unwrap();
    t.settle();
    for who in ["carl", "new", "owner"] {
        assert_eq!(lines(&t, who), before, "{who}");
    }
    // Whoever keeps order has a line in the moderation log: one for the
    // code that was used, and none for replacing one.
    let log = t.core("owner").moderation_log().unwrap();
    let used = log.iter().filter(|l| {
        matches!(
            l.what,
            crate::moderation::What::Action {
                action: pooch_auth::ModAction::Recovered,
                ..
            }
        )
    });
    let used: Vec<_> = used.map(|l| (l.by, l.target)).collect();
    assert_eq!(used, [(bob, bob)]);
}

// ------------------------------------- joining that takes more than one try

/// The files on Ann's computer that hold an unfinished join.
fn unfinished(t: &Town) -> Vec<std::path::PathBuf> {
    crate::joining::kept(&t.dir.path().join("at-ann"))
}

fn has(bytes: &[u8], code: &RecoveryCode) -> bool {
    bytes.windows(16).any(|w| w == code.as_bytes())
}

impl Town {
    fn people(&self) -> usize {
        self.c.host.store().membership().state().members.len()
    }

    /// Messages are under way for a while, so that a cut can catch them.
    fn slow(&self) {
        self.c.net.set_faults(pooch_transport_mem::Faults {
            min_delay: 3,
            max_delay: 3,
            ..pooch_transport_mem::Faults::NONE
        });
    }

    /// Ann tries to join and is cut off for good as soon as `when` holds.
    fn ann_is_cut_off(&mut self, link: &str, when: impl Fn(&MemCommunity) -> bool) {
        let e = self.c.join_while("ann", link, None, |c, ann| {
            if when(c) {
                c.net.partition(&[vec![ann]]);
            }
        });
        assert_eq!(e.unwrap_err().code(), "net.unreachable");
        self.c.net.heal();
    }

    /// Ann is in, once. Her code waits as after any join, is nowhere else,
    /// and brings her back on a computer that never saw the community.
    fn anns_code_is_hers(&mut self, before: usize) -> RecoveryCode {
        self.settle();
        assert_eq!(self.people(), before + 1, "one new person");
        let ann = self.id("ann");
        let core = self.core("ann");
        assert_eq!(core.code_status().unwrap(), CodeStatus::Waiting);
        let code = core.code_to_save().unwrap();
        assert_eq!(found(self.dir.path(), &code, &[]), [FILE]);
        save(self.core("ann"));
        assert_eq!(found(self.dir.path(), &code, &[]), [""; 0]);
        let dir = self.new.path().to_path_buf();
        self.c.recover("anns-new", &dir, &code, |_| ()).unwrap();
        assert_eq!(self.id("anns-new"), ann);
        assert_eq!(self.devices(ann), [self.key("anns-new")]);
        code
    }
}

/// The server has added Ann, and its answer never arrives. Neither does
/// anything on her second try. Pooch is closed and opened each time.
#[test]
fn after_drops_and_restarts_ann_has_the_code_that_is_in_her_first_entry() {
    let mut t = town(1740);
    let link = t.c.invite(Some(1)).unwrap();
    let before = t.people();
    t.slow();
    t.ann_is_cut_off(&link, |c| {
        c.host.store().membership().state().members.len() > before
    });
    assert_eq!(t.people(), before + 1, "she is in and doesn't know");
    let [file] = &unfinished(&t)[..] else {
        panic!("kept");
    };
    let kept = std::fs::read(file).unwrap();
    t.ann_is_cut_off(&link, |_| true);
    assert_eq!(std::fs::read(file).unwrap(), kept, "the same one goes on");

    t.c.join("ann", &link, None).unwrap();
    assert!(unfinished(&t).is_empty());
    let code = t.anns_code_is_hers(before);
    assert!(has(&kept, &code), "it was on disk all along");
}

/// The same while Pooch stays open, which dials again by itself.
#[test]
fn after_a_drop_without_a_restart_ann_has_the_code_that_is_in_her_first_entry() {
    let mut t = town(1741);
    let link = t.c.invite(Some(1)).unwrap();
    let before = t.people();
    t.slow();
    let (mut dropped, mut n) = (false, 0);
    let mut kept = Vec::new();
    let home = t.dir.path().join("at-ann");
    t.c.join_while("ann", &link, None, |c, ann| {
        if !dropped && c.host.store().membership().state().members.len() > before {
            dropped = true;
            kept = std::fs::read(&crate::joining::kept(&home)[0]).unwrap();
            c.net.partition(&[vec![ann]]);
        } else if dropped {
            n += 1;
            if n == 5 {
                c.net.heal();
            }
        }
    })
    .unwrap();
    assert!(dropped);
    assert!(unfinished(&t).is_empty());
    let code = t.anns_code_is_hers(before);
    assert!(has(&kept, &code));
}

/// Kept from an earlier try, and then the server says no for good.
#[test]
fn a_refused_join_leaves_no_code_behind() {
    let mut t = town(1742);
    let link = t.c.invite(None).unwrap();
    let before = t.people();
    let home = t.dir.path().join("at-ann");
    t.slow();
    // Her request never arrives.
    t.ann_is_cut_off(&link, |_| !crate::joining::kept(&home).is_empty());
    assert_eq!(t.people(), before);
    assert_eq!(unfinished(&t).len(), 1);
    t.c.host.revoke_invites().unwrap();
    let e = t.c.join("ann", &link, None).unwrap_err();
    assert_eq!(e.code(), "invite.withdrawn");
    let mut left = Vec::new();
    files(&home, &mut left);
    assert_eq!(left, [""; 0].map(std::path::PathBuf::from));
}

/// Agents have none, however often they try.
#[test]
fn an_agent_that_was_cut_off_has_no_code_either() {
    let mut t = town(1744);
    let bob = t.id("bob");
    let link = t.c.invite(None).unwrap();
    let before = t.people();
    t.slow();
    let e = t.c.join_while("robo", &link, Some(bob), |c, robo| {
        if c.host.store().membership().state().members.len() > before {
            c.net.partition(&[vec![robo]]);
        }
    });
    assert!(e.is_err());
    t.c.net.heal();
    t.c.join("robo", &link, Some(bob)).unwrap();
    t.settle();
    assert_eq!(t.people(), before + 1);
    let robo = t.id("robo");
    let m = t.c.host.store().membership();
    assert!(m.recovery_keys_of(&robo).is_empty());
    assert_eq!(t.core("robo").code_status().unwrap(), CodeStatus::None);
    assert!(!t.c.nodes["robo"].dir.join(FILE).exists());
}

/// Ann's app by hand: what it sends, step by step, to a server that a test
/// plays.
struct ByHand {
    keep: crate::joining::Keep,
    join: crate::member::Enroll,
    server: PeerId,
    challenge: Control,
}

fn by_hand_join(t: &mut Town, home: &Path, link: &str, agent_of: Option<IdentityId>) -> ByHand {
    let invite = pooch_invite::Invite::from_link(link).unwrap();
    let server = t.core("carl").server_peer();
    let info = crate::setup::server_info_from(invite.iroh().unwrap(), &PublicKey([0; 32]));
    let agent = agent_of.map(|_| "robo");
    let (keep, before) =
        crate::joining::Keep::open(home, &invite, &server.0, agent, [81; 32]).unwrap();
    let community = invite.community;
    let join = crate::member::Enroll::new(
        crate::member::EnrollMode::Join { invite, agent_of },
        SigningKey::from_seed(keep.device()),
        PeerId([82; 32]),
        crate::setup::dial_info(&info).unwrap(),
    )
    .keeping(keep.clone(), before);
    let challenge = Control::Challenge {
        nonce: [1; 32],
        community,
        heads: vec![community],
    };
    ByHand {
        keep,
        join,
        server,
        challenge,
    }
}

impl ByHand {
    fn up(&mut self) {
        self.join.handle(TransportEvent::PeerUp {
            peer: self.server,
            inbound: false,
        });
    }

    fn gone(&mut self) {
        self.join.handle(TransportEvent::PeerGone {
            peer: self.server,
            reason: pooch_transport::GoneReason::Closed,
        });
    }

    fn hears(&mut self, c: &Control) {
        let frame = Frame::new(c.to_frame()).unwrap();
        self.join.handle(TransportEvent::Frame {
            from: self.server,
            frame,
        });
    }

    fn says(&mut self) -> Vec<Control> {
        let outs = self.join.drain().unwrap();
        outs.into_iter()
            .filter_map(|o| match o {
                Out::Send { bytes, .. } => Some(Control::decode(&bytes[1..]).unwrap()),
                _ => None,
            })
            .collect()
    }

    fn connects_to_a_new_server(&mut self) -> Vec<Control> {
        self.up();
        self.hears(&Control::Level { level: LEVEL });
        let challenge = self.challenge.clone();
        self.hears(&challenge);
        self.says()
    }

    fn connects_to_an_old_server(&mut self) -> Vec<Control> {
        self.up();
        let challenge = self.challenge.clone();
        self.hears(&challenge);
        self.says()
    }
}

/// The server was new enough on the first try and isn't any more (a backup
/// was put back, say). It is asked nothing, not even "are we in?".
#[test]
fn an_old_server_on_the_second_try_hears_nothing_and_leaves_nothing() {
    let mut t = town(1745);
    let link = t.c.invite(None).unwrap();
    for restart in [false, true] {
        let home = tempfile::tempdir().unwrap();
        let mut a = by_hand_join(&mut t, home.path(), &link, None);
        let said = a.connects_to_a_new_server();
        assert!(matches!(
            said[..],
            [Control::Level { .. }, Control::Join { .. }]
        ));
        assert_eq!(crate::joining::kept(home.path()).len(), 1);
        a.gone();
        if restart {
            a = by_hand_join(&mut t, home.path(), &link, None);
        }
        assert_eq!(a.connects_to_an_old_server(), []);
        let e = a.join.result().unwrap().unwrap_err();
        assert_eq!(e.code(), "host.too_old");
        assert!(e.to_string().contains("has to be updated first"), "{e}");
        a.keep.failed(e);
        assert!(crate::joining::kept(home.path()).is_empty());
    }
}

/// What a server said on a connection that broke off counts for that one.
#[test]
fn the_level_is_asked_on_every_connection() {
    let mut t = town(1746);
    let link = t.c.invite(None).unwrap();
    let home = tempfile::tempdir().unwrap();
    let mut a = by_hand_join(&mut t, home.path(), &link, None);
    a.up();
    a.hears(&Control::Level { level: LEVEL });
    a.says();
    a.gone();
    assert_eq!(a.connects_to_an_old_server(), []);
    let e = a.join.result().unwrap().unwrap_err();
    assert_eq!(e.code(), "host.too_old");
    // Against a new one the second try asks first, as the same person.
    let mut a = by_hand_join(&mut t, home.path(), &link, None);
    let said = a.connects_to_a_new_server();
    let Control::Join {
        identity_genesis, ..
    } = &said[1]
    else {
        panic!("{said:?}");
    };
    let ann = pooch_crypto::hash_blake3(identity_genesis);
    a.gone();
    let said = a.connects_to_a_new_server();
    assert!(
        matches!(&said[..], [Control::Level { .. }, Control::DeviceAuth { identity, .. }] if *identity == ann),
        "{said:?}"
    );
    // An agent's first entry is new to an old server, too.
    let bob = t.id("bob");
    let mut robo = by_hand_join(&mut t, home.path(), &link, Some(bob));
    assert_eq!(robo.connects_to_an_old_server(), []);
    let e = robo.join.result().unwrap().unwrap_err();
    assert_eq!(e.code(), "host.too_old");
}

/// If the code can't be written down, the server never hears of the
/// identity it belongs to.
#[test]
fn nothing_is_sent_before_the_code_is_on_disk() {
    let mut t = town(1747);
    let link = t.c.invite(None).unwrap();
    let home = tempfile::tempdir().unwrap();
    let mut a = by_hand_join(&mut t, home.path(), &link, None);
    // No folder can be made there.
    std::fs::write(home.path().join("joining"), "in the way").unwrap();
    a.up();
    a.hears(&Control::Level { level: LEVEL });
    let challenge = a.challenge.clone();
    a.hears(&challenge);
    for _ in 0..2 {
        assert!(matches!(a.join.drain(), Err(CoreError::Store(_))));
    }
    std::fs::remove_file(home.path().join("joining")).unwrap();
    let said = a.says();
    assert!(matches!(
        said[..],
        [Control::Level { .. }, Control::Join { .. }]
    ));
    assert_eq!(crate::joining::kept(home.path()).len(), 1);
}

impl Town {
    /// For when somebody is cut off, so that nothing settles.
    fn steps(&mut self) {
        for _ in 0..300 {
            self.c.step().unwrap();
        }
    }
}
