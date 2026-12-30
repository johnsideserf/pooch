//! Junk entries: one member with a modified app and a lot of membership entries,
//! or one that no version knows. Written before the fix; where a test
//! didn't fail then, it says so.
//!
//! Carl is the one with the modified app. What he signs goes through his
//! own connection, like everything a modified app can do.

use pooch_wire::Kind;

use super::review::named;
use super::*;

type What = (Kind, Vec<u8>);

/// Something an ordinary member may not do.
fn not_allowed(n: u64) -> What {
    let body = Body::ChannelCreate(pooch_wire::body::ChannelCreate {
        name: format!("junk-{n}"),
        topic: String::new(),
    });
    (body.kind(), body.encode())
}

/// Something every member may do as often as they like.
fn allowed(n: u64) -> What {
    named(&format!("Carl {n}"))
}

impl Town {
    /// `who`'s app signs `many` entries that all cite the same old heads.
    fn flood(&mut self, who: &str, many: u64, what: fn(u64) -> What) {
        let (key, author, start) = (self.device_of(who), self.id(who), self.heads());
        for n in 0..many {
            let e = self.signed(&key, author, start.clone(), n, what(n));
            self.core(who).receive_unanchored(e.bytes());
        }
    }

    pub(super) fn steps_of(&mut self, n: u32) {
        for _ in 0..n {
            self.c.step().unwrap();
        }
    }

    /// Everything that a community needs its membership history for. In
    /// words, what went wrong first.
    pub(super) fn life_goes_on(&mut self) -> Result<(), String> {
        self.cut("bob");
        self.c.reconnect("bob");
        self.c
            .run_until(MAX, |c| *c.nodes["bob"].core.auth() == AuthState::Ready)
            .map_err(|e| format!("Bob can't sign in: {e}"))?;
        self.writes("bob", "still here")?;
        let link = self.c.invite(None).unwrap();
        self.c
            .join("dora", &link, None)
            .map_err(|e| format!("Dora can't join: {e}"))?;
        self.writes("dora", "hello")?;
        let dora = self.id("dora");
        let ban = crate::moderation::BanWith::default();
        self.core("owner")
            .ban_member(dora, ban)
            .map_err(|e| format!("nobody can be banned: {e}"))?;
        self.c
            .run_until(MAX, |c| c.nodes["dora"].core.ended().is_some())
            .map_err(|e| format!("Dora is still in: {e}"))?;
        let phone = self.key("phone");
        self.remove("bob", phone);
        self.c
            .run_until(MAX, |c| c.nodes["phone"].core.ended().is_some())
            .map_err(|e| format!("the phone is still in: {e}"))?;
        self.recover()
            .map_err(|e| format!("the code doesn't work: {e}"))?;
        self.writes("new", "me again")
    }

    /// `who` writes as people do, through the outbox, and the owner reads
    /// it. (`say` skips the outbox, and with it the wait that junk could
    /// make endless.)
    pub(super) fn writes(&mut self, who: &str, text: &str) -> Result<(), String> {
        let general = self.general;
        let draft = crate::send::Draft::Message {
            text: text.into(),
            reply_to: None,
            mentions: Vec::new(),
        };
        let queued = self.core(who).queue(general, draft);
        queued.map_err(|e| format!("{who} can't write: {e}"))?;
        self.owner_reads(text)
            .map_err(|e| format!("what {who} wrote isn't sent: {e}"))
    }

    pub(super) fn owner_reads(&mut self, text: &str) -> Result<(), String> {
        let general = self.general;
        self.c
            .run_until(MAX, |c| {
                let owner = &c.nodes["owner"].core;
                let view = owner.view(&general);
                view.is_some_and(|v| v.messages.iter().any(|m| m.text == text))
            })
            .map_err(|e| format!("the owner doesn't see {text:?}: {e}"))
    }

    fn taken_from(&self, who: &str) -> usize {
        let id = self.id(who);
        let m = self.c.host.store().membership();
        let theirs = m.entries().iter();
        theirs.filter(|e| e.entry().author == id).count()
    }
}

/// Entries that count for nobody.
#[test]
fn j1_two_thousand_entries_that_never_count_stop_nobody() {
    let mut t = town(3900);
    t.flood("carl", 2000, not_allowed);
    t.steps_of(200);
    assert_eq!(t.life_goes_on(), Ok(()));
}

/// Entries that do.
#[test]
fn j1_two_thousand_entries_that_count_stop_nobody() {
    let mut t = town(3901);
    t.flood("carl", 2000, allowed);
    t.steps_of(200);
    assert_eq!(t.life_goes_on(), Ok(()));
}

/// One entry of a critical kind that no version knows.
#[test]
fn j2_an_unknown_critical_kind_by_a_member_blocks_nobody() {
    let mut t = town(3902);
    t.flood("carl", 1, |_| (Kind(1000), vec![0x80]));
    t.steps_of(200);
    assert_eq!(t.life_goes_on(), Ok(()));
}

/// The same past the door: a server from before, or a dishonest one, has it.
/// The app doesn't rely on the server to be left alone.
#[test]
fn j2_nor_does_one_that_a_server_took() {
    let mut t = town(3903);
    let (key, carl, at) = (t.device_of("carl"), t.id("carl"), t.heads());
    t.forge(&key, carl, at, 1, (Kind(1000), vec![0x80]));
    t.settle();
    assert_eq!(t.life_goes_on(), Ok(()));
}

// ------------------------------------------- written along with the fix

/// What does stop an app: the community's level, raised by the owner above
/// what the app knows. What people wrote waits. An honest server that is
/// itself too old doesn't take such an entry, so nobody can stop everybody
/// by raising it to something that no version knows.
#[test]
fn j2_a_level_above_ours_stops_the_app_and_loses_nothing() {
    let mut t = town(3919);
    let general = t.general;
    let level = |level| {
        let b = Body::ProtocolLevel(pooch_wire::body::ProtocolLevel { level });
        (b.kind(), b.encode())
    };
    let (owner, carl) = (t.id("owner"), t.id("carl"));
    let (key, his, at) = (t.device_of("owner"), t.device_of("carl"), t.heads());
    let next = pooch_wire::LEVEL + 1;
    let up = t.signed(&key, owner, at.clone(), 1, level(next));
    let not_his = t.signed(&his, carl, at, 2, level(next));
    for e in [&up, &not_his] {
        assert!(t.c.host.take_in(e.bytes()).is_err());
    }
    t.core("bob").receive_unanchored(not_his.bytes());
    t.core("bob").say(general, "still fine").unwrap();

    let ok = pooch_log::LogStatus::Ok;
    assert_eq!(t.core("bob").store().log_status(), ok);
    t.core("bob").receive_unanchored(up.bytes());
    assert_ne!(t.core("bob").store().log_status(), ok);
    let len = t.core("bob").store().len();
    let e = t.core("bob").say(general, "too old").unwrap_err();
    assert!(e.to_string().contains("newer version"), "{e}");
    let e = t.core("bob").set_profile("Robert", None).unwrap_err();
    assert!(e.to_string().contains("newer version"), "{e}");
    let draft = crate::send::Draft::Message {
        text: "waits".into(),
        reply_to: None,
        mentions: Vec::new(),
    };
    t.core("bob").queue(general, draft).unwrap();
    t.steps_of(100);
    assert_eq!(t.core("bob").outbox().items().count(), 1, "it waits");
    assert_eq!(t.core("bob").store().len(), len, "nothing was signed");
}

/// A server that has thousands of loose ends already, whoever let them in,
/// ties them together, and everybody hears of a few.
#[test]
fn j3_a_server_with_any_number_of_loose_ends_lets_people_in() {
    let mut t = town(3904);
    let (key, carl) = (t.device_of("carl"), t.id("carl"));
    // From before anybody was there, the server neither.
    let at = vec![t.c.host.store().community()];
    for n in 0..1500 {
        t.forge(&key, carl, at.clone(), n, allowed(n));
    }
    let len = t.c.host.store().len();
    t.steps_of(200);
    assert!(t.heads().len() < 40, "{}", t.heads().len());
    let more = t.c.host.store().len() - len;
    assert!(more < 30, "{more} entries to tie them together");
    let c = t.c.host.store().community();
    let m = t.c.host.store().membership();
    let server = t.c.host.profile().device.public();
    for e in m.entries().iter().filter(|e| e.entry().device == server) {
        assert!(m.counted_when_signed(e), "nobody has to take that");
    }
    let few = |t: &MemCommunity| {
        let s = t.nodes["bob"].core.store();
        s.len() > 1500 && s.heads(&c).len() < 40
    };
    let r = t.c.run_until(MAX, few);
    let (s, h) = (t.core("bob").store().len(), t.c.host.store().len());
    let ends = t.core("bob").store().heads(&c).len();
    assert!(r.is_ok(), "Bob has {s} of {h}, with {ends} loose ends");
    assert_eq!(t.life_goes_on(), Ok(()));
}

/// While it isn't sure of its own past, the server signs nothing, so it
/// doesn't tie anything either. Its first message fits all the same.
#[test]
fn j3_the_first_message_fits_while_nothing_can_be_tied() {
    let mut t = town(3905);
    let (key, carl, at) = (t.device_of("carl"), t.id("carl"), t.heads());
    let files: Vec<_> = std::fs::read_dir(&t.c.host_dir)
        .unwrap()
        .map(|f| f.unwrap().path())
        .filter(|p| p.ends_with("entries.log"))
        .map(|p| (p.clone(), std::fs::read(&p).unwrap()))
        .collect();
    assert_eq!(files.len(), 1);
    t.core("owner").create_channel("since", false).unwrap();
    t.settle();
    t.steps_of(100);
    for who in ["owner", "bob", "carl", "phone"] {
        t.cut(who);
    }
    for (path, bytes) in files {
        std::fs::write(path, bytes).unwrap();
    }
    t.c.restart_host().unwrap();
    for n in 0..1500 {
        t.forge(&key, carl, at.clone(), n, allowed(n));
    }
    assert!(t.c.host.node().lost_something());
    let peer = PeerId([74; 32]);
    t.c.host.handle(TransportEvent::PeerUp {
        peer,
        inbound: true,
    });
    let outs = t.c.host.drain().unwrap();
    let first = outs.iter().find_map(|o| match o {
        Out::Send { to, bytes } if *to == peer && bytes[0] == CH_CONTROL => {
            assert!(bytes.len() <= pooch_transport::MAX_FRAME);
            match Control::decode(&bytes[1..]).unwrap() {
                Control::Challenge { heads, .. } => Some(heads.len()),
                _ => None,
            }
        }
        _ => None,
    });
    assert!(first.is_some_and(|n| n > 0 && n <= pooch_log::CITED));
}

/// What can't be sent is an error that says what kind of message it was,
/// and nothing of what is in it. The rest goes out.
#[test]
fn j3_a_message_that_is_too_large_is_an_error() {
    let mut t = town(3906);
    let to = t.core("bob").server_peer();
    let link = "secret".repeat(6000);
    let too_large = Control::InviteCreated { link };
    let fine = Control::Level { level: LEVEL };
    let send = |c: &Control| Out::Send {
        to,
        bytes: c.to_frame(),
    };
    let outs = vec![send(&too_large), send(&fine)];
    let net = &mut t.c.nodes.get_mut("bob").unwrap().net;
    let e = crate::apply(outs, net).unwrap_err();
    assert_eq!(e.what, "control InviteCreated");
    assert!(e.len > pooch_transport::MAX_FRAME);
    assert!(!e.to_string().contains("secret"), "{e}");
    let outs = vec![Out::unsent(("sync Statement", 40_000))];
    let e = crate::apply(outs, net).unwrap_err();
    assert_eq!(e.what, "sync Statement");
}

impl Town {
    fn rejected(&self) -> usize {
        self.c.host.node().rejected().len()
    }

    /// Everything `who` holds of the membership history is on the server.
    pub(super) fn all_arrived(&mut self, who: &str) -> bool {
        let c = self.c.host.store().community();
        let heads = self.core(who).store().heads(&c);
        heads.iter().all(|h| self.c.host.store().contains(h))
    }

    /// `who`'s app signs `many` entries, one on top of the other, as an
    /// honest one does that has been offline.
    pub(super) fn a_long_time_offline(&mut self, who: &str, many: u64) {
        let (key, author) = (self.device_of(who), self.id(who));
        let c = self.c.host.store().community();
        let mut on = self.core(who).store().heads(&c);
        for n in 0..many {
            let e = self.signed(&key, author, on, n, allowed(n));
            on = vec![e.id()];
            self.core(who).receive_unanchored(e.bytes());
        }
    }
}

/// Four hundred changes at once, and nobody notices a limit.
#[test]
fn j4_weeks_offline_arrive_at_once() {
    let mut t = town(3907);
    t.cut("bob");
    t.a_long_time_offline("bob", 400);
    t.c.reconnect("bob");
    t.c.run_until(MAX, |c| c.ready("bob")).unwrap();
    t.steps_of(200);
    assert!(t.all_arrived("bob"));
}

/// More than the limit: what is over waits on the device, and comes in with
/// time. The app isn't thrown out, and neither is the message that builds
/// on all of it.
#[test]
fn j4_what_is_over_the_limit_waits_and_isnt_lost() {
    let mut t = town(3908);
    let limit = pooch_sync::DEVICE_BURST as usize;
    let mut time = 10_000;
    t.c.host.time_is(time);
    t.cut("bob");
    t.a_long_time_offline("bob", limit as u64 + 100);
    let general = t.general;
    t.core("bob").say(general, "back again").unwrap();
    t.c.reconnect("bob");
    t.c.run_until(MAX, |c| c.ready("bob")).unwrap();
    t.steps_of(400);
    let taken = t.taken_from("bob");
    assert!((limit - 20..=limit + 1).contains(&taken), "{taken}");
    assert!(!t.all_arrived("bob"));
    // The others go on meanwhile.
    t.core("carl").say(general, "hello").unwrap();
    t.owner_reads("hello").unwrap();
    for _ in 0..100 {
        if t.all_arrived("bob") {
            break;
        }
        time += 10 * pooch_sync::POINT_EVERY;
        t.c.host.time_is(time);
        t.steps_of(60);
    }
    assert!(t.all_arrived("bob"));
    t.owner_reads("back again").unwrap();
    assert_eq!(t.rejected(), 0);
}

/// Nobody uses up somebody else's points by writing their name on junk.
#[test]
fn j4_junk_in_somebody_elses_name_costs_them_nothing() {
    let mut t = town(3909);
    let (key, bob, at) = (t.device_of("carl"), t.id("bob"), t.heads());
    for n in 0..1200 {
        let e = t.signed(&key, bob, at.clone(), n, allowed(n));
        t.core("carl").receive_unanchored(e.bytes());
    }
    t.steps_of(300);
    let general = t.general;
    t.core("bob").set_profile("Robert", None).unwrap();
    t.core("bob").say(general, "it's me").unwrap();
    t.owner_reads("it's me").unwrap();
    assert!(t.all_arrived("bob"));
}

/// The stolen phone signs without a pause. The laptop gets rid of it, and a
/// recovery does too.
#[test]
fn j4_a_flood_by_the_phone_doesnt_keep_it_in() {
    for (seed, code) in [(3910, false), (3911, true)] {
        let mut t = town(seed);
        let (bob, phone) = (t.id("bob"), t.key("phone"));
        t.flood("phone", 2000, allowed);
        t.steps_of(5);
        if code {
            t.recover().unwrap();
        } else {
            t.remove("bob", phone);
        }
        let (key, mut n) = (t.device_of("phone"), 0);
        for _ in 0..1000 {
            if !t.devices(bob).contains(&phone) {
                break;
            }
            for _ in 0..3 {
                let at = t.heads();
                n += 1;
                let e = t.signed(&key, bob, at, 5000 + n, allowed(5000 + n));
                t.core("phone").receive_unanchored(e.bytes());
            }
            t.c.step().unwrap();
        }
        assert!(!t.devices(bob).contains(&phone), "{code}: still there");
        let who = if code { "new" } else { "bob" };
        t.c.run_until(MAX, |c| !c.nodes[who].core.is_removing())
            .unwrap();
        t.steps_of(50);
        let general = t.general;
        t.c.wait_can_post(who, &general, MAX).unwrap();
        t.core(who).say(general, "gone").unwrap();
        t.owner_reads("gone").unwrap();
    }
}

/// All devices of a person share a limit as well: a thief who adds more
/// devices doesn't get more. What others sign in that person's name, and is
/// refused, doesn't count for it.
#[test]
fn j4_more_devices_dont_get_more() {
    let mut t = town(3921);
    t.c.host.time_is(1_000_000);
    let bob = t.id("bob");
    let (laptop, phone) = (t.device_of("bob"), t.device_of("phone"));
    let third = SigningKey::from_seed([92; 32]);
    let mut n = 0;
    let mut hand_in = |t: &mut Town, key: &SigningKey, on: &mut Vec<EntryId>, what: What| {
        n += 1;
        let e = t.signed(key, bob, on.clone(), n, what);
        let r = t.c.host.take_in(e.bytes());
        if r.is_ok() {
            *on = vec![e.id()];
        }
        r.map_err(|e| format!("{e:?}"))
    };
    let mut on = t.heads();
    for seed in 100..104 {
        let stranger = SigningKey::from_seed([seed; 32]);
        for i in 0..400 {
            let r = hand_in(&mut t, &stranger, &mut on, allowed(i));
            assert!(r.is_err_and(|e| e.contains("NeverCounted")));
        }
    }
    let add = device(Body::DeviceAdd, third.public());
    hand_in(&mut t, &laptop, &mut on, add).unwrap();
    for i in 1..pooch_sync::DEVICE_BURST {
        hand_in(&mut t, &laptop, &mut on, allowed(i)).unwrap();
    }
    for i in 0..pooch_sync::DEVICE_BURST {
        hand_in(&mut t, &phone, &mut on, allowed(i)).unwrap();
    }
    let r = hand_in(&mut t, &third, &mut on, allowed(1));
    assert!(r.is_err_and(|e| e.contains("TooMuch")));
}

/// The removal of a device goes by other limits, but only one by a device
/// that is the person's now: else anybody could have the server look at
/// forged ones without end.
#[test]
fn j4_forged_removals_run_out_as_well() {
    let mut t = town(3920);
    let (bob, phone, at) = (t.id("bob"), t.key("phone"), t.heads());
    let (carl, laptop) = (t.device_of("carl"), t.device_of("bob"));
    let removal = || device(Body::DeviceRemove, phone);
    let too_much = |r: Result<(), pooch_sync::LocalError>| {
        matches!(
            r,
            Err(pooch_sync::LocalError::NotTaken(
                pooch_sync::NotTaken::TooMuch
            ))
        )
    };
    t.c.host.time_is(1_000_000);
    for n in 0..pooch_sync::DEVICE_BURST {
        let e = t.signed(&carl, bob, at.clone(), n, removal());
        let r = t.c.host.take_in(e.bytes());
        assert!(r.is_err() && !too_much(r), "{n}");
    }
    let e = t.signed(&carl, bob, at.clone(), 5000, removal());
    assert!(too_much(t.c.host.take_in(e.bytes())));
    // Bob's own goes through, also after his laptop has signed a lot.
    let mut on = at;
    for n in 0..pooch_sync::DEVICE_BURST {
        let e = t.signed(&laptop, bob, on, n, allowed(n));
        t.c.host.take_in(e.bytes()).unwrap();
        on = vec![e.id()];
    }
    let more = t.signed(&laptop, bob, on.clone(), 6000, allowed(6000));
    assert!(too_much(t.c.host.take_in(more.bytes())));
    let e = t.signed(&laptop, bob, on, 7000, removal());
    t.c.host.take_in(e.bytes()).unwrap();
    assert!(!t.devices(bob).contains(&phone));
}

/// An entry that is refused is refused for good, and costs the app that has
/// it nothing but what it builds on it. An honest app never has one.
#[test]
fn j5_whoever_signs_junk_is_not_thrown_out() {
    let mut t = town(3912);
    let before = t.taken_from("carl");
    t.flood("carl", 40, not_allowed);
    t.steps_of(200);
    assert_eq!(t.rejected(), 0);
    assert_eq!(t.taken_from("carl"), before, "the server keeps none of it");
    assert_eq!(t.heads().len(), 1);
    assert_eq!(*t.core("carl").auth(), AuthState::Ready);
}

/// Honest entries that don't count when they arrive, or fall later: two
/// admins ban each other, and what else one of them did before he knew.
#[test]
fn j5_disputed_entries_still_get_through() {
    let mut t = town(3913);
    let (bob, carl) = (t.id("bob"), t.id("carl"));
    for id in [bob, carl] {
        t.core("owner").set_role(id, Role::Admin).unwrap();
        t.settle();
    }
    t.cut("bob");
    let with = crate::moderation::BanWith::default;
    let his = t.core("bob").ban_member(carl, with()).unwrap();
    let hers = t.core("carl").ban_member(bob, with()).unwrap();
    t.steps_of(100);
    t.c.reconnect("bob");
    t.steps_of(400);
    for id in [his, hers] {
        assert!(t.c.host.store().contains(&id));
    }
    let state = t.c.host.store().membership().state();
    assert!(state.is_member(&bob) && state.is_member(&carl));
    assert_eq!(state.pending.len(), 2, "the owner is asked");
}

// ------------------------------------------ circles of entries

fn device(kind: fn(DeviceChange) -> Body, device: PublicKey) -> What {
    let body = kind(DeviceChange { device });
    (body.kind(), body.encode())
}

/// The phone signs entries that depend on each other and on its
/// own removal, as if it hadn't heard. Since spike 15 only what a removal's
/// signer had seen decides about it, so there is no circle, with or without
/// the server's door.
#[test]
fn a_stolen_device_cant_void_its_removal() {
    for (seed, door) in [(3914, true), (3915, false)] {
        let mut t = town(seed);
        let bob = t.id("bob");
        let (key, laptop) = (t.device_of("phone"), t.key("bob"));
        let at = t.heads();
        t.remove("bob", key.public());
        assert_eq!(t.put_out("phone"), Ended::DeviceRemoved);
        t.settle();
        let helper = SigningKey::from_seed([91; 32]);
        let add = t.signed(
            &key,
            bob,
            at.clone(),
            1,
            device(Body::DeviceAdd, helper.public()),
        );
        let out = device(Body::DeviceRemove, laptop);
        let by_helper = t.signed(&helper, bob, vec![add.id()], 2, out.clone());
        let mut both = vec![add.id(), by_helper.id()];
        both.sort();
        let by_phone = t.signed(&key, bob, both, 3, out);
        for e in [&add, &by_helper, &by_phone] {
            if door {
                t.core("carl").receive_unanchored(e.bytes());
            } else {
                t.c.host.store_past_the_door(e.bytes());
                assert!(t.c.host.store().contains(&e.id()));
            }
        }
        t.steps_of(300);
        let left = t.devices(bob);
        assert!(!left.contains(&key.public()), "{door}: the phone is back");
        assert!(!left.contains(&helper.public()), "{door}: its helper is in");
        assert_eq!(left.contains(&laptop), door);
    }
}

/// Bob, whom another admin banned, hands in a removal and on top
/// of it a ban of that admin, as if he hadn't heard. Each was right when it
/// was signed, for all anybody can tell, so no door can refuse them. Both
/// bans used to fall, and Bob was an admin again without anybody being
/// asked. Now the owner is, in the same words as for any mutual ban, and
/// what the owner decides holds.
#[test]
fn an_admin_cant_void_an_equals_ban_without_the_owner() {
    let mut t = town(3916);
    let link = t.c.invite(None).unwrap();
    t.c.join("dora", &link, None).unwrap();
    t.settle();
    let (bob, carl, dora) = (t.id("bob"), t.id("carl"), t.id("dora"));
    for id in [bob, carl] {
        t.core("owner").set_role(id, Role::Admin).unwrap();
        t.settle();
    }
    let at = t.heads();
    let with = crate::moderation::BanWith::default();
    t.core("carl").ban_member(bob, with).unwrap();
    assert_eq!(t.put_out("bob"), Ended::Banned);
    t.settle();
    let key = t.device_of("bob");
    let first = Body::MemberRemove(pooch_wire::body::MemberRemove { target: dora });
    let first = t.signed(&key, bob, at, 1, (first.kind(), first.encode()));
    let his = Body::Ban(pooch_wire::body::Ban {
        target: carl,
        reason: None,
    });
    let his = t.signed(&key, bob, vec![first.id()], 2, (his.kind(), his.encode()));
    let all = [&first, &his].map(|e| e.bytes().to_vec()).to_vec();
    t.appeal("bob", all);
    t.steps_of(200);

    // Both wait, and both are ordinary members, on every device.
    for who in ["owner", "carl"] {
        let state = t.core(who).state();
        for id in [bob, carl] {
            assert_eq!(state.role(&id), Some(Role::Member), "{who}");
        }
        assert!(state.is_member(&dora), "{who}: Dora has no part in it");
        let mut asked = t.core(who).reviews();
        asked.sort_by_key(|p| p.by);
        let mut want = [(bob, carl), (carl, bob)];
        want.sort();
        let is: Vec<_> = asked.iter().map(|p| (p.by, p.target)).collect();
        assert_eq!(is, want, "{who}");
        assert!(asked.iter().all(|p| !p.remove), "{who}: both are bans");
    }
    assert!(
        t.core("carl").decide(bob, true).is_err(),
        "not his to decide"
    );

    t.core("owner").decide(bob, true).unwrap();
    t.core("owner").decide(carl, false).unwrap();
    t.steps_of(200);
    for who in ["owner", "carl"] {
        let state = t.core(who).state();
        assert!(state.is_banned(&bob) && state.is_member(&carl), "{who}");
        assert!(state.pending.is_empty(), "{who}");
    }
}
