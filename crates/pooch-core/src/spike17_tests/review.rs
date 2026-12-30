//! What the security review of spike 17 found on the way to the server and
//! in the app. Each test was written before the fix and failed.

use std::collections::VecDeque;

use pooch_wire::{Entry, Kind};

use super::*;

const DAY: u64 = 86_400_000;

impl Town {
    pub(super) fn heads(&self) -> Vec<EntryId> {
        let s = self.c.host.store();
        s.heads(&s.community())
    }

    /// An entry by a modified app.
    pub(super) fn signed(
        &self,
        by: &SigningKey,
        author: IdentityId,
        parents: Vec<EntryId>,
        ts: u64,
        (kind, body): (Kind, Vec<u8>),
    ) -> SignedEntry {
        let c = self.c.host.store().community();
        Entry {
            community: c,
            log: c,
            kind,
            author,
            seq: 900,
            parents,
            ts,
            body,
            ..Entry::default()
        }
        .sign(by)
    }

    /// The same, straight to the server.
    pub(super) fn forge(
        &mut self,
        by: &SigningKey,
        author: IdentityId,
        parents: Vec<EntryId>,
        ts: u64,
        what: (Kind, Vec<u8>),
    ) -> EntryId {
        let e = self.signed(by, author, parents, ts, what);
        self.c.host.store_past_the_door(e.bytes());
        assert!(self.c.host.store().contains(&e.id()), "the server took it");
        e.id()
    }

    pub(super) fn device_of(&self, who: &str) -> SigningKey {
        self.c.nodes[who].core.profile().device.duplicate()
    }
}

pub(super) fn named(name: &str) -> (Kind, Vec<u8>) {
    let body = Body::ProfileSet(pooch_wire::body::ProfileSet {
        name: name.into(),
        avatar: None,
    });
    (body.kind(), body.encode())
}

/// Finding 2: entries of other people that cite nothing new.
#[test]
fn f2_junk_by_a_member_doesnt_stop_a_recovery() {
    let mut t = town(1760);
    let c = t.c.host.store().community();
    let carl = t.id("carl");
    for n in 0..65u8 {
        let mut seed = [77; 32];
        seed[0] = n;
        let by = SigningKey::from_seed(seed);
        t.forge(&by, carl, vec![c], u64::from(n), named("junk"));
    }
    t.settle();
    t.recover().unwrap();
}

/// Finding 2, the second place: the stolen phone fans out its own.
#[test]
fn f2_a_fan_of_entries_by_the_stolen_phone_doesnt_stop_a_recovery() {
    let mut t = town(1761);
    let bob = t.id("bob");
    let phone = t.device_of("phone");
    let start = t.heads();
    let later = crate::entries::now_ms() + DAY;
    for n in 0..250u64 {
        t.forge(&phone, bob, start.clone(), later + n, named("thief"));
    }
    assert!(t.heads().len() >= 250);
    let (code, dir) = (t.code.clone(), t.new.path().to_path_buf());
    let r = t.c.recover("new", &dir, &code, |_| ());
    assert_eq!(r.map_err(|e| e.to_string()), Ok(()));
    assert_eq!(t.devices(bob), [t.key("new")]);
}

/// Finding 2: more of them than one entry can cite. Each stands on its own,
/// so nothing but naming all of them shows that they were seen.
#[test]
fn f2_more_loose_ends_than_an_entry_can_cite_dont_stop_a_recovery() {
    let mut t = town(1769);
    let bob = t.id("bob");
    let phone = t.device_of("phone");
    let start = t.heads();
    let many = crate::report::MAX_OWN as u64 + 300;
    for n in 0..many {
        t.forge(&phone, bob, start.clone(), n, named("thief"));
    }
    let len = t.c.host.store().len();
    t.recover().unwrap();
    assert_eq!(t.devices(bob), [t.key("new")]);
    let m = t.c.host.store().membership();
    let all = m.entries().iter();
    let theirs = all.filter(|e| e.entry().author == bob && e.entry().ts < many);
    let stand = theirs.filter(|e| m.is_effective(&e.id())).count();
    assert_eq!(stand as u64, many);
    let more = t.c.host.store().len() - len;
    assert!(more < 20, "{more} entries for one recovery");
}

/// How the real transport treats a server that sends faster than the line
/// is: 256 messages wait, and what is more than that is gone. Of the first
/// 40 messages, every third is lost as well.
fn over_a_narrow_line(t: &mut Town, r: &Recovery, mut c: Contact) -> Contact {
    let me = PeerId(pooch_transport_iroh::endpoint_id(&r.transport()));
    let server = t.core("carl").server_peer();
    let mut line: VecDeque<Vec<u8>> = VecDeque::new();
    let mut sent = 0;
    t.c.host.handle(TransportEvent::PeerUp {
        peer: me,
        inbound: true,
    });
    for _ in 0..4000 {
        for o in c.drain().unwrap() {
            if let Out::Send { bytes, .. } = o {
                let frame = Frame::new(bytes).unwrap();
                t.c.host.handle(TransportEvent::Frame { from: me, frame });
            }
        }
        for o in t.c.host.drain().unwrap() {
            match o {
                Out::Send { to, bytes } if to == me => {
                    sent += 1;
                    // Not the greeting: without it there is no line.
                    let lost = sent > 2 && sent < 40 && sent % 3 == 0;
                    if line.len() < 256 && !lost {
                        line.push_back(bytes);
                    }
                }
                _ => {}
            }
        }
        for _ in 0..2 {
            if let Some(bytes) = line.pop_front() {
                let frame = Frame::new(bytes).unwrap();
                c.handle(TransportEvent::Frame {
                    from: server,
                    frame,
                });
            }
        }
        if c.is_done() {
            break;
        }
        t.c.host.on_tick();
        c.on_tick();
    }
    c
}

/// Finding 3: a history longer than the line is fast, and an answer in
/// several parts, some of which get lost.
#[test]
fn f3_nothing_gets_lost_on_a_slow_line() {
    let mut t = town(1762);
    let (bob, carl) = (t.id("bob"), t.id("carl"));
    let by = t.device_of("carl");
    for n in 0..400u64 {
        let at = t.heads();
        t.forge(&by, carl, at, n, (Kind::PROFILE_SET, vec![1; 29 * 1024]));
    }
    let phone = t.device_of("phone");
    for n in 0..320u64 {
        let at = t.heads();
        let name = format!("{} {n}", "x".repeat(27));
        t.forge(&phone, bob, at, n, named(&name));
    }
    let (code, dir) = (t.code.clone(), t.new.path().to_path_buf());
    let mut r = t.proof(&code, &dir);
    let ask = r.ask().unwrap();
    let c = over_a_narrow_line(&mut t, &r, ask);
    assert!(c.progress() > 2, "one part only: {}", c.progress());
    assert_eq!(r.answered(c).map_err(|e| e.code()), Ok(()));
    let l = r.outlook().unwrap();
    assert_eq!(l.changes.len(), 300);
    assert!(l.more_changes >= 20, "it says that there is more");
}

/// Finding 3: the most somebody who recovers takes in can't be reached by
/// what somebody else writes.
#[test]
fn f3_one_member_cant_reach_the_limit_on_the_answer() {
    let mut t = town(1763);
    let carl = t.id("carl");
    let by = t.device_of("carl");
    for n in 0..10u64 {
        let at = t.heads();
        t.forge(&by, carl, at, n, (Kind::PROFILE_SET, vec![1; 29 * 1024]));
    }
    let (code, dir) = (t.code.clone(), t.new.path().to_path_buf());
    let mut r = t.proof(&code, &dir);
    let mut ask = r.ask().unwrap();
    ask.report_max = 256 * 1024;
    let c = t.c.call(&r, ask).unwrap();
    assert_eq!(r.answered(c).map_err(|e| e.code()), Ok(()));
}

/// Finding 3: a line so slow that reading the report takes most of a
/// minute. But a minute it is, also for somebody who asks for more.
#[test]
fn f3_the_server_waits_for_a_slow_line() {
    a_slow_line(1777, 400, true);
    a_slow_line(1812, 900, false);
}

fn a_slow_line(seed: u64, then: u32, taken: bool) {
    let mut t = town(seed);
    let bob = t.id("bob");
    let phone = t.device_of("phone");
    for n in 0..320u64 {
        let at = t.heads();
        let name = format!("{} {n}", "x".repeat(27));
        t.forge(&phone, bob, at, n, named(&name));
    }
    let new = SigningKey::from_seed([51; 32]).public();
    let code = t.code.clone();
    let said = prove_by_hand(&mut t, &code, new);
    assert!(matches!(
        said[..],
        [Control::RecoverReport { last: false, .. }]
    ));
    // Longer than a sign-in may take.
    let wait = |t: &mut Town, n| (0..n).for_each(|_| t.c.step().unwrap());
    wait(&mut t, 400);
    let said = say_by_hand(&mut t, vec![Control::RecoverNext { part: 1 }]);
    assert!(matches!(said[..], [Control::RecoverReport { part: 1, .. }]));
    wait(&mut t, then);
    let entry = by_hand(&t, &code, bob, new, 150, t.heads());
    let said = say_by_hand(&mut t, vec![Control::RecoverEntry { entry }]);
    let welcome = matches!(said.last(), Some(Control::Welcome { .. }));
    assert_eq!((welcome, t.devices(bob) == [new]), (taken, taken));
}

/// Two who proved the same code at the same time: the first entry counts,
/// and the slower one gets nothing, then or when it tries again.
#[test]
fn of_two_with_the_same_code_the_first_wins() {
    let mut t = town(1780);
    let bob = t.id("bob");
    let slow = SigningKey::from_seed([51; 32]).public();
    let code = t.code.clone();
    let said = prove_by_hand(&mut t, &code, slow);
    assert!(matches!(said[..], [Control::RecoverReport { .. }]));
    let cites = t.heads();
    t.recover().unwrap();
    // Its session ended when the other entry came in.
    let entry = by_hand(&t, &code, bob, slow, 150, cites);
    let said = say_by_hand(&mut t, vec![Control::RecoverEntry { entry }]);
    assert!(said.is_empty(), "{said:?}");
    t.settle();
    assert_eq!(t.devices(bob), [t.key("new")]);
    let said = prove_by_hand(&mut t, &code, slow);
    assert!(matches!(said[..], [Control::Refused { .. }]), "{said:?}");
}

/// Undoing never overwrites what somebody decided since.
#[test]
fn what_somebody_changed_since_isnt_undone() {
    let mut t = town(1779);
    let (bob, carl) = (t.id("bob"), t.id("carl"));
    t.core("owner").set_role(bob, Role::Admin).unwrap();
    t.settle();
    let up = t.core("phone").set_role(carl, Role::Mod).unwrap();
    t.settle();
    t.core("owner").set_role(carl, Role::Member).unwrap();
    t.settle();
    t.recover().unwrap();
    t.settle();
    let mine = t.core("new").my_changes();
    let (_, undo) = mine.iter().find(|(c, _)| c.id == up).unwrap();
    assert_eq!(*undo, crate::recovery::Undo::Changed);
    assert!(t.core("new").undo(&up).is_err());
}

/// A used code that only replaces itself once more, to have a new one that
/// nobody knows of. It leaves the devices alone, so it hides nothing that
/// would fall; the server doesn't take it all the same.
#[test]
fn a_used_code_cant_be_replaced_again() {
    let mut t = town(1778);
    let bob = t.id("bob");
    t.recover().unwrap();
    t.settle();
    let c = t.c.host.store().community();
    let server = t.core("carl").server_peer();
    let old = t.code.key_for(&server.0);
    let next = SigningKey::from_seed([98; 32]).public();
    let body = pooch_wire::body::IdentityRecover {
        next,
        devices: None,
    };
    let e = crate::recovery::recover_entry(c, bob, &old, vec![bob], body);
    t.core("carl").receive_unanchored(e.bytes());
    let carls = t.core("carl").store().membership();
    assert!(carls.recovery_keys_of(&bob).contains(&next), "it is good");
    t.steps();
    let store = t.c.host.store();
    assert!(!store.contains(&e.id()));
    assert_eq!(store.membership().recovery_keys_of(&bob).len(), 1);
}

/// Finding 5: an entry in Bob's name that he never signed, made long before,
/// with the latest date there is.
#[test]
fn f5_somebody_elses_junk_makes_nothing_fall() {
    let mut t = town(1765);
    let c = t.c.host.store().community();
    let bob = t.id("bob");
    let by = SigningKey::from_seed([77; 32]);
    t.forge(&by, bob, vec![c], u64::MAX, named("junk"));
    t.settle();
    t.core("owner").set_role(bob, Role::Admin).unwrap();
    t.settle();
    t.core("bob").create_channel("honest", false).unwrap();
    t.settle();
    let (code, dir) = (t.code.clone(), t.new.path().to_path_buf());
    t.c.recover("new", &dir, &code, |l| {
        let own = l.changes.iter().map(|c| c.what.as_str());
        let own: Vec<&str> = own.collect();
        assert!(!own.iter().any(|w| w.contains("junk")), "{own:?}");
    })
    .unwrap();
    t.settle();
    assert!(t.core("carl").channel("honest").is_ok());
    let state = t.core("carl").store().membership().state();
    assert_eq!(state.role(&bob), Some(Role::Admin));
}

/// Finding 6: the entry arrived, the answer didn't, and the next try hands
/// it in again.
#[test]
fn f6_trying_again_after_a_lost_answer_keeps_the_next_code() {
    let mut t = town(1766);
    let (code, dir) = (t.code.clone(), t.new.path().to_path_buf());
    let mut r = t.proof(&code, &dir);
    let ask = r.ask().unwrap();
    let ask = t.c.call(&r, ask).unwrap();
    r.answered(ask).unwrap();
    let hand_in = r.hand_in("new").unwrap();
    let c = t.c.call(&r, hand_in).unwrap();
    assert!(c.is_done(), "the server has it");
    // And here Pooch stops.
    drop((c, r));
    let r = t.proof(&code, &dir);
    let me = r.unfinished().unwrap();
    let again = r.again().unwrap().unwrap();
    let c = t.c.call(&r, again).unwrap();
    let ended = r.finish(c).map_err(|e| e.code());
    assert!(me.join("recovery-code.next").exists(), "gone: {ended:?}");
    assert_eq!(ended, Ok(me.clone()));
    // Once it has caught up, the next code is the one to save.
    t.c.reopen("new", &me).unwrap();
    t.settle();
    let next = save(t.core("new"));
    assert_eq!(t.refusal(&next), None);
}

/// Finding 6: a server that says no, whatever it did: only this device's
/// own log takes the next code away, when it shows that somebody else was
/// faster.
#[test]
fn f6_only_the_log_erases_the_next_code() {
    let mut t = town(1771);
    let code = t.c.owner_code().clone();
    let dir = t.dir.path().to_path_buf();
    let me = t.c.nodes["owner"].dir.clone();
    t.c.nodes.remove("owner");
    let mut r = t.proof(&code, &dir);
    let ask = r.ask().unwrap();
    let ask = t.c.call(&r, ask).unwrap();
    r.answered(ask).unwrap();
    let lost = r.hand_in("x").unwrap();
    let mut lost = nothing_arrives(&mut t, &r, lost);
    lost.on_control(Control::Refused {
        code: "recovery.used".into(),
        message: "It wasn't you.".into(),
    });
    assert_eq!(r.finish(lost).unwrap_err().code(), "recovery.used");
    let next = me.join("recovery-code.next");
    assert!(next.exists());

    // Not caught up: that is a case of its own.
    t.c.reopen("owner", &me).unwrap();
    t.core("owner").profile.config.recovery = None;
    assert_eq!(t.core("owner").code_status().unwrap(), CodeStatus::OnItsWay);
    let e = t.core("owner").code_to_save().unwrap_err().to_string();
    assert!(e.contains("hasn't caught up"), "{e}");

    // The same code on another computer.
    let new = t.new.path().to_path_buf();
    t.c.recover("new", &new, &code, |_| ()).unwrap();
    t.settle();
    assert_eq!(t.put_out("owner"), Ended::Recovered);
    assert!(next.exists(), "that is only what the server says");
    t.hand_all("owner");
    assert_eq!(
        t.core("owner").code_status().unwrap(),
        CodeStatus::Elsewhere
    );
    assert!(!next.exists());
}

/// Finding 7 at the client: somebody claims the laptop Bob recovers on.
#[test]
fn f7_a_claimed_laptop_can_be_recovered_on() {
    let mut t = town(1767);
    let c = t.c.host.store().community();
    let owner = t.id("owner");
    t.c.link_device("desk", "owner").unwrap();
    t.settle();
    let mallory = SigningKey::from_seed([66; 32]);
    let whose = IdentityGenesis::Person {
        recovery: PublicKey([1; 32]),
    };
    let g = crate::entries::identity_genesis(&mallory, c, &[c], whose, 1);
    t.c.host.store_past_the_door(g.bytes());
    let claim = Body::DeviceAdd(DeviceChange {
        device: t.key("desk"),
    });
    let body = (claim.kind(), claim.encode());
    t.forge(&mallory, g.id(), vec![g.id()], 1, body);
    t.settle();
    let me = t.c.nodes["desk"].dir.clone();
    // In the place where a computer keeps its own profile.
    let home = tempfile::tempdir().unwrap();
    let there = pooch_store::paths::me_dir(home.path(), &c.to_hex());
    std::fs::create_dir_all(there.parent().unwrap()).unwrap();
    t.c.nodes.remove("desk");
    std::fs::rename(&me, &there).unwrap();
    let code = t.c.owner_code().clone();
    let r = t.c.recover("desk", home.path(), &code, |_| ());
    assert_eq!(r.map_err(|e| e.to_string()), Ok(()));
    assert_eq!(t.devices(owner), [t.key("desk")]);
}

/// Finding 8: the thief had Bob banned. The owner lifts the ban and sends a
/// new link, and with his code Bob is Bob again.
#[test]
fn f8_the_code_and_a_new_invite_bring_somebody_back_after_a_ban() {
    let mut t = town(1768);
    let (bob, carl) = (t.id("bob"), t.id("carl"));
    t.core("owner").set_role(bob, Role::Admin).unwrap();
    t.settle();
    t.core("phone").set_role(carl, Role::Admin).unwrap();
    t.settle();
    let with = crate::moderation::BanWith::default();
    t.core("carl").ban_member(bob, with).unwrap();
    assert_eq!(t.put_out("bob"), Ended::Banned);
    t.settle();
    let (code, dir) = (t.code.clone(), t.new.path().to_path_buf());
    let old_link = t.c.invite(None).unwrap();
    let with_link = |t: &mut Town, link: &str| {
        let server = crate::recovery::read_address(link).unwrap();
        let r = Recovery::new(&dir, server, &code).unwrap().invited(link);
        let r = t.c.recover_with("new", r, |l| {
            assert_eq!(l.role, None, "it says that he was removed");
        });
        r.map_err(|e| e.code())
    };
    // While he is banned, no link helps.
    let no = with_link(&mut t, &old_link);
    assert_eq!(no.unwrap_err(), "member.banned");
    t.core("owner").unban_member(bob).unwrap();
    t.settle();
    // Not without a link, nor with one from before he was put out.
    assert_eq!(t.refusal(&code).as_deref(), Some("member.removed"));
    let again = crate::moderation::BanWith::default();
    t.core("owner").ban_member(bob, again).unwrap();
    t.settle();
    t.core("owner").unban_member(bob).unwrap();
    t.settle();
    let no = with_link(&mut t, &old_link);
    assert_eq!(no.unwrap_err(), "invite.withdrawn", "a ban does that");
    assert!(t.c.host.store().membership().recoveries_of(&bob).is_empty());

    let link = t.c.invite(None).unwrap();
    assert_eq!(with_link(&mut t, &link), Ok(()));
    t.settle();
    assert_eq!(t.id("new"), bob, "the same person");
    assert_eq!(t.devices(bob), [t.key("new")]);
    let state = t.core("carl").store().membership().state();
    assert_eq!(
        state.role(&bob),
        Some(Role::Member),
        "and no more than that"
    );
    t.say("new", "it's me again");
    assert!(t.sees("carl", "it's me again"));

    // The same after a removal, which leaves the links as they are.
    let code = save(t.core("new"));
    let old_link = t.c.invite(None).unwrap();
    t.core("owner").remove_member(bob, false).unwrap();
    assert_eq!(t.put_out("new"), Ended::Removed);
    t.settle();
    for (link, want) in [
        (Some(old_link), Err("invite.before_removal")),
        (None, Ok(())),
    ] {
        let link = link.unwrap_or_else(|| t.c.invite(None).unwrap());
        let dir = t.new.path().join("another");
        let server = crate::recovery::read_address(&link).unwrap();
        let r = Recovery::new(&dir, server, &code).unwrap().invited(&link);
        let r = t.c.recover_with("third", r, |_| ());
        let r = r.map_err(|e| e.code());
        assert_eq!(
            r.as_ref().map_err(String::as_str),
            want.as_ref().map_err(|e| *e)
        );
    }
    assert_eq!(t.devices(bob), [t.key("third")]);
}

/// Guarantee A against a modified app that has the code: an entry that
/// hides what Bob's devices did would make it fall, and the ban of Dora, the
/// role of Carl and Bob's own channel with it. The server takes it neither
/// from the one who recovers nor from another member.
#[test]
fn a_recovery_that_hides_things_isnt_taken() {
    let mut t = town(1772);
    let c = t.c.host.store().community();
    let (bob, carl) = (t.id("bob"), t.id("carl"));
    t.core("owner").set_role(bob, Role::Admin).unwrap();
    t.settle();
    let before = t.heads();
    t.core("bob").set_role(carl, Role::Mod).unwrap();
    t.settle();
    let new = SigningKey::from_seed([51; 32]).public();
    let code = t.code.clone();
    let good = by_hand(&t, &code, bob, new, 150, t.heads());
    for (n, parents) in [vec![c], vec![bob], before].into_iter().enumerate() {
        let entry = by_hand(&t, &code, bob, new, 151 + n as u8, parents);
        let id = SignedEntry::decode(&entry).unwrap().id();
        // Through Carl's app, which has no opinion about it. The server
        // wants nothing to do with that app any more, so once is enough.
        if n == 0 {
            t.core("carl").receive_unanchored(&entry);
            t.steps();
            assert!(!t.c.host.store().contains(&id), "from Carl");
        }
        // And through the front door.
        let said = hand_in_by_hand(&mut t, &code, new, vec![entry]);
        let Some(Control::Refused { code, .. }) = said.last() else {
            panic!("{said:?}");
        };
        assert_eq!(code, "recovery.not_accepted");
        assert!(!t.c.host.store().contains(&id));
    }
    let state = t.c.host.store().membership().state();
    assert_eq!(state.role(&carl), Some(Role::Mod));
    let said = hand_in_by_hand(&mut t, &code, new, vec![good]);
    assert!(matches!(said.last(), Some(Control::Welcome { .. })));
    let state = t.c.host.store().membership().state();
    assert_eq!(state.role(&carl), Some(Role::Mod));
    assert_eq!(t.devices(bob), [new]);
}

const BY_HAND: PeerId = PeerId([70; 32]);

/// Proves the code by hand, for `device`, on a connection of its own.
pub(super) fn prove_by_hand(t: &mut Town, code: &RecoveryCode, device: PublicKey) -> Vec<Control> {
    let reason = pooch_transport::GoneReason::Closed;
    let peer = BY_HAND;
    t.c.host.handle(TransportEvent::PeerGone { peer, reason });
    let inbound = true;
    t.c.host.handle(TransportEvent::PeerUp { peer, inbound });
    let nonce = heard_by(&mut t.c, peer).iter().find_map(|c| match c {
        Control::Challenge { nonce, .. } => Some(*nonce),
        _ => None,
    });
    let server = t.c.nodes["owner"].core.server_peer();
    let c = t.c.host.store().community();
    let key = code.key_for(&server.0);
    let tr = recover_transcript(&c, &server.0, &peer.0, &nonce.unwrap(), &device);
    let hello = Control::Recover {
        key: key.public(),
        device,
        invite: None,
        sig: key.sign(&tr),
    };
    say_by_hand(t, vec![Control::Level { level: LEVEL }, hello])
}

pub(super) fn say_by_hand(t: &mut Town, all: Vec<Control>) -> Vec<Control> {
    for m in all {
        let frame = Frame::new(m.to_frame()).unwrap();
        let from = BY_HAND;
        t.c.host.handle(TransportEvent::Frame { from, frame });
    }
    heard_by(&mut t.c, BY_HAND)
}

fn hand_in_by_hand(
    t: &mut Town,
    code: &RecoveryCode,
    device: PublicKey,
    entries: Vec<Vec<u8>>,
) -> Vec<Control> {
    prove_by_hand(t, code, device);
    let all = entries.into_iter();
    say_by_hand(
        t,
        all.map(|entry| Control::RecoverEntry { entry }).collect(),
    )
}

/// Guarantees A and B together: what the stolen phone does while Bob is
/// using his code waits until he is done, and then it is too late. Whatever
/// it did before stands, and nothing it writes can keep him from it.
#[test]
fn a_busy_thief_cant_race_a_recovery() {
    let mut t = town(1773);
    let (bob, carl) = (t.id("bob"), t.id("carl"));
    t.core("owner").set_role(bob, Role::Admin).unwrap();
    t.settle();
    t.core("phone").create_channel("earlier", false).unwrap();
    t.settle();
    let new = SigningKey::from_seed([51; 32]).public();
    let code = t.code.clone();
    let said = prove_by_hand(&mut t, &code, new);
    assert!(matches!(said[..], [Control::RecoverReport { .. }]));
    let cites = t.heads();
    t.core("phone").create_channel("race", false).unwrap();
    t.core("phone").set_role(carl, Role::Admin).unwrap();
    t.core("owner").create_channel("not-his", false).unwrap();
    for _ in 0..60 {
        t.c.step().unwrap();
    }
    let has = |t: &Town, name: &str| {
        let state = t.c.host.store().membership().state();
        state.channels.values().any(|c| c.name == name)
    };
    assert!(!has(&t, "race"), "it waits");
    assert!(has(&t, "not-his"), "nobody else waits");
    let entry = by_hand(&t, &code, bob, new, 150, cites);
    let said = say_by_hand(&mut t, vec![Control::RecoverEntry { entry }]);
    assert!(matches!(said.last(), Some(Control::Welcome { .. })));
    t.settle();
    assert_eq!(t.devices(bob), [new]);
    assert!(has(&t, "earlier") && !has(&t, "race"));
    let state = t.c.host.store().membership().state();
    assert_eq!(state.role(&carl), Some(Role::Member));
    assert_eq!(state.role(&bob), Some(Role::Admin));
}

/// Using a code keeps trying, like joining does: the server is away at
/// first, and then the line drops right after it took the entry. The same
/// try dials again and finds out that it is in, without a second entry.
#[test]
fn using_a_code_dials_until_it_knows() {
    let mut t = town(1776);
    let bob = t.id("bob");
    let (code, dir) = (t.code.clone(), t.new.path().to_path_buf());
    let mut r = t.proof(&code, &dir);
    let ask = r.ask().unwrap();
    let ask = t.c.call(&r, ask).unwrap();
    r.answered(ask).unwrap();
    let mut c = r.hand_in("new").unwrap();
    let me = PeerId(pooch_transport_iroh::endpoint_id(&r.transport()));
    let server = t.core("carl").server_peer();
    let gone = |peer| TransportEvent::PeerGone {
        peer,
        reason: pooch_transport::GoneReason::Closed,
    };
    let up = |peer, inbound| TransportEvent::PeerUp { peer, inbound };
    let dials = |c: &mut Contact| {
        for _ in 0..400 {
            c.on_tick();
            let outs = c.drain().unwrap();
            if outs.iter().any(|o| matches!(o, Out::Connect(_))) {
                return true;
            }
        }
        false
    };
    for _ in 0..3 {
        assert!(dials(&mut c), "it gave up");
        c.handle(gone(server));
        assert!(!c.is_done());
    }
    for lost in [true, false] {
        assert!(dials(&mut c), "it gave up");
        t.c.host.handle(up(me, true));
        c.handle(up(server, false));
        for _ in 0..10 {
            let said = heard_by(&mut t.c, me);
            let there = !t.c.host.store().membership().recoveries_of(&bob).is_empty();
            if lost && there {
                break;
            }
            for m in said {
                c.on_control(m);
            }
            for o in c.drain().unwrap() {
                if let Out::Send { bytes, .. } = o {
                    let frame = Frame::new(bytes).unwrap();
                    t.c.host.handle(TransportEvent::Frame { from: me, frame });
                }
            }
        }
        assert_eq!(c.is_done(), !lost);
        t.c.host.handle(gone(me));
        c.handle(gone(server));
    }
    let made = t.c.host.store().membership().recoveries_of(&bob).len();
    assert_eq!(made, 1);
    let me = r.finish(c).unwrap();
    t.c.reopen("new", &me).unwrap();
    t.settle();
    assert_eq!(t.core("new").code_status().unwrap(), CodeStatus::Waiting);
}

/// The other end of holding things back: somebody who proves the code and
/// then does nothing doesn't keep Bob's devices waiting for good.
#[test]
fn what_was_held_back_goes_on_when_nobody_recovers() {
    let mut t = town(1774);
    let bob = t.id("bob");
    t.core("owner").set_role(bob, Role::Admin).unwrap();
    t.settle();
    let new = SigningKey::from_seed([51; 32]).public();
    let code = t.code.clone();
    prove_by_hand(&mut t, &code, new);
    t.core("bob").create_channel("patience", false).unwrap();
    for n in 0..1300 {
        t.c.step().unwrap();
        if n % 50 == 0 {
            // Asking for the same part again is no progress.
            say_by_hand(&mut t, vec![Control::RecoverNext { part: 0 }]);
        }
        if n == 60 {
            assert!(t.core("carl").channel("patience").is_err());
        }
    }
    t.settle();
    assert!(t.core("carl").channel("patience").is_ok());
}

/// A used code opens nothing: it hears that it worked, for the device it
/// was used for, and is not signed in as that device.
#[test]
fn a_used_code_doesnt_sign_anybody_in() {
    let mut t = town(1775);
    t.recover().unwrap();
    t.settle();
    let (code, new) = (t.code.clone(), t.key("new"));
    let said = prove_by_hand(&mut t, &code, new);
    assert!(matches!(said[..], [Control::Welcome { .. }]), "{said:?}");
    assert!(t.c.host.signed_in().all(|(p, ..)| p != BY_HAND));
    let other = SigningKey::from_seed([52; 32]).public();
    let said = prove_by_hand(&mut t, &code, other);
    assert!(matches!(&said[..], [Control::Refused { code, .. }] if code == "recovery.used"));
    // On the computer itself, the same.
    t.c.nodes.remove("new");
    let dir = t.new.path().to_path_buf();
    let mut r = t.proof(&code, &dir);
    let ask = r.ask().unwrap();
    let ask = t.c.call(&r, ask).unwrap();
    let e = r.answered(ask).unwrap_err();
    assert!(e.to_string().contains("already, and it worked"), "{e}");
}
