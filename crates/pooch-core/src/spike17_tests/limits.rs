//! What the review of the limits against junk found: limits that hit the
//! wrong person, a ban of the server written as if long ago, and traffic
//! that never ends. Each test failed before its fix, unless it says so.

use pooch_wire::Kind;
use pooch_wire::body::{Ban, DmOpen, MemberRemove, RoleSet};
use pooch_wire::envelope::Sealed;

use super::review::named;
use super::*;

type What = (Kind, Vec<u8>);

fn ban(target: IdentityId) -> What {
    let body = Body::Ban(Ban {
        target,
        reason: None,
    });
    (body.kind(), body.encode())
}

fn role(target: IdentityId, role: Role) -> What {
    let body = Body::RoleSet(RoleSet { target, role });
    (body.kind(), body.encode())
}

fn remove(target: IdentityId) -> What {
    let body = Body::MemberRemove(MemberRemove { target });
    (body.kind(), body.encode())
}

fn device(kind: fn(DeviceChange) -> Body, device: PublicKey) -> What {
    let body = kind(DeviceChange { device });
    (body.kind(), body.encode())
}

fn numbered(n: u32) -> SigningKey {
    let mut seed = [93; 32];
    seed[..4].copy_from_slice(&n.to_be_bytes());
    SigningKey::from_seed(seed)
}

/// Points that one of [`Town::large`]'s messages costs.
const LARGE: u64 = 26;

impl Town {
    /// `many` messages as large as they get, one on top of the other, signed
    /// by `key` like the real one `like`, in the app of `holder`.
    pub(super) fn large(&mut self, key: &SigningKey, like: &Entry, many: u64, holder: &str) {
        let mut body = Sealed::decode(&like.body).unwrap();
        body.ciphertext = vec![7; 25 * 1024];
        let body = body.encode();
        let mut on = like.parents.clone();
        for n in 0..many {
            let e = Entry {
                seq: 70_000 + n,
                parents: on,
                body: body.clone(),
                ..like.clone()
            }
            .sign(key);
            on = vec![e.id()];
            self.core(holder).receive_unanchored(e.bytes());
        }
    }

    fn is_member(&self, id: &IdentityId) -> bool {
        self.c.host.store().membership().state().is_member(id)
    }

    /// Until the server has `id`, at most `steps`.
    fn taken_within(&mut self, id: &EntryId, steps: u32) -> bool {
        let id = *id;
        let r = self.c.run_until(steps, |c| c.host.store().contains(&id));
        r.is_ok()
    }
}

// ------------------------------------- finding 2: who pays, and what waits

/// Bob's phone was stolen, and he has removed it. The thief signs with its
/// key, as if before that, and a friend hands it in. That is the friend's
/// to pay for.
#[test]
fn j7_a_removed_phone_costs_bob_nothing() {
    let mut t = town(4000);
    t.c.host.time_is(1_000_000);
    let real = t.stencil("phone");
    let phone = t.device_of("phone");
    t.remove("bob", phone.public());
    assert_eq!(t.put_out("phone"), Ended::DeviceRemoved);
    t.settle();
    t.large(&phone, &real, 1000, "carl");
    t.steps_of(400);
    t.writes("bob", "it's me").unwrap();
}

/// The same with changes to the membership history, by the phone and by a
/// device that it "adds" as if it were still Bob's.
#[test]
fn j7_a_removed_phone_uses_up_none_of_bobs_changes() {
    let mut t = town(4001);
    t.c.host.time_is(1_000_000);
    let (bob, phone, at) = (t.id("bob"), t.device_of("phone"), t.heads());
    t.remove("bob", phone.public());
    assert_eq!(t.put_out("phone"), Ended::DeviceRemoved);
    t.settle();
    let helper = numbered(1);
    let add = t.signed(&phone, bob, at, 1, device(Body::DeviceAdd, helper.public()));
    t.c.host.take_in(add.bytes()).unwrap();
    for key in [&phone, &helper] {
        let mut on = vec![add.id()];
        for n in 0..pooch_sync::DEVICE_BURST {
            let e = t.signed(key, bob, on, 10 + n, named(&format!("not Bob {n}")));
            if t.c.host.take_in(e.bytes()).is_err() {
                break;
            }
            on = vec![e.id()];
        }
    }
    let id = t.core("bob").set_profile("Robert", None).unwrap();
    assert!(t.taken_within(&id, 1000));
}

/// The owner has more to say than anybody may at once. What the owner
/// decides doesn't wait for that: neither for the message whose ID comes
/// first, nor for the pause.
#[test]
fn j7_a_ban_gets_past_a_stuck_message() {
    let mut t = town(4002);
    let real = t.stencil("owner");
    let key = t.device_of("owner");
    let many = pooch_sync::WRITE_BURST / LARGE + 200;
    t.large(&key, &real, many, "owner");
    t.steps_of(400);
    let sent = t.on_the_server("owner") as u64;
    assert!(sent < many, "{sent}: nothing is stuck");
    for n in 0..20 {
        let id = t.core("owner").create_channel(&format!("c{n}"), false);
        let id = id.unwrap();
        assert!(t.taken_within(&id, 100), "change {n} waits");
    }
    let carl = t.id("carl");
    let with = crate::moderation::BanWith::default();
    let id = t.core("owner").ban_member(carl, with).unwrap();
    assert!(t.taken_within(&id, 100));
    assert!(!t.is_member(&carl));
}

/// Bob's laptop has changed more than it may at once. The removal of the
/// phone doesn't wait for that, and neither does it fail because it builds
/// on what the server hasn't got. His ban of Carl comes as soon as there is
/// room again.
#[test]
fn j7_a_removal_gets_past_a_stuck_change() {
    let mut t = town(4003);
    let (bob, carl) = (t.id("bob"), t.id("carl"));
    t.core("owner").set_role(bob, Role::Admin).unwrap();
    t.settle();
    let mut time = 1_000_000;
    t.c.host.time_is(time);
    t.cut("bob");
    t.a_long_time_offline("bob", pooch_sync::DEVICE_BURST + 5);
    t.c.reconnect("bob");
    t.c.run_until(MAX, |c| *c.nodes["bob"].core.auth() == AuthState::Ready)
        .unwrap();
    t.steps_of(200);
    assert!(!t.all_arrived("bob"), "nothing is stuck");
    let with = crate::moderation::BanWith::default();
    let ban = t.core("bob").ban_member(carl, with).unwrap();
    let phone = t.key("phone");
    t.remove("bob", phone);
    t.steps_of(200);
    assert!(!t.devices(bob).contains(&phone), "the phone is still in");
    for _ in 0..12 {
        time += pooch_sync::POINT_EVERY;
        t.c.host.time_is(time);
        t.steps_of(60);
    }
    assert!(t.c.host.store().contains(&ban));
    assert!(!t.is_member(&carl));
}

/// The phone uses up all that Bob may change, with a helper that it adds.
/// (A device by itself gets half.) He gets rid of both, and then his ban
/// goes through.
#[test]
fn j7_a_stolen_phone_and_its_helper_dont_stop_bob() {
    let mut t = town(4004);
    let (bob, carl) = (t.id("bob"), t.id("carl"));
    t.core("owner").set_role(bob, Role::Admin).unwrap();
    t.settle();
    let mut time = 1_000_000;
    t.c.host.time_is(time);
    let (phone, helper) = (t.device_of("phone"), numbered(2));
    let add = device(Body::DeviceAdd, helper.public());
    let add = t.signed(&phone, bob, t.heads(), 1, add);
    t.c.host.take_in(add.bytes()).unwrap();
    let mut on = vec![add.id()];
    for key in [&phone, &helper] {
        for n in 0..pooch_sync::DEVICE_BURST {
            let e = t.signed(key, bob, on.clone(), 10 + n, named(&format!("Bob {n}")));
            if t.c.host.take_in(e.bytes()).is_err() {
                break;
            }
            on = vec![e.id()];
        }
    }
    let with = crate::moderation::BanWith::default();
    let ban = t.core("bob").ban_member(carl, with).unwrap();
    t.steps_of(100);
    assert!(!t.c.host.store().contains(&ban), "it isn't used up");
    for gone in [phone.public(), helper.public()] {
        t.remove("bob", gone);
        t.steps_of(100);
        assert!(!t.devices(bob).contains(&gone));
    }
    time += 2 * pooch_sync::POINT_EVERY;
    t.c.host.time_is(time);
    assert!(t.taken_within(&ban, 1000));
    assert!(!t.is_member(&carl));
}

// ------------------------------- finding 4: the server, banned long ago

/// The server lets everybody in. A ban of it that is written as if from
/// before would put out whoever joined since.
#[test]
fn j7_the_server_cant_be_banned_as_if_long_ago() {
    let mut t = town(4005);
    let bob = t.id("bob");
    let server = t.core("bob").server_identity().unwrap();
    t.core("owner").set_role(bob, Role::Admin).unwrap();
    t.settle();
    let old = t.heads();
    let link = t.c.invite(None).unwrap();
    t.c.join("dora", &link, None).unwrap();
    t.settle();
    let dora = t.id("dora");
    t.steps_of(pooch_sync::GRACE as u32 + 1);
    // Bob, an admin, or somebody with the owner's device.
    for who in ["bob", "owner"] {
        let (id, key) = (t.id(who), t.device_of(who));
        let ways = [ban(server), remove(server), role(server, Role::Member)];
        for (n, what) in ways.into_iter().enumerate() {
            let e = t.signed(&key, id, old.clone(), n as u64, what);
            assert!(t.c.host.take_in(e.bytes()).is_err(), "{who} {n}");
            t.core("bob").receive_unanchored(e.bytes());
            t.steps_of(100);
            assert!(!t.c.host.store().contains(&e.id()), "{who} {n}");
        }
    }
    assert!(t.is_member(&dora));
    t.writes("dora", "still here").unwrap();
    // One that has seen everything is the owner's to sign, and not Bob's.
    for (who, taken) in [("bob", false), ("owner", true)] {
        let e = t.signed(&t.device_of(who), t.id(who), t.heads(), 9, ban(server));
        assert_eq!(t.c.host.take_in(e.bytes()).is_ok(), taken, "{who}");
        assert_eq!(t.is_member(&server), !taken, "{who}");
        assert!(t.is_member(&dora));
    }
}

/// Passes without the fix: what the owner can do about such a ban, if one
/// got in all the same, or was one of a person. There is no button for it
/// yet. A demotion of who signed it, on what the ban builds on: that
/// is a higher rank's word from the same moment, so the ban falls, and
/// everybody is back.
#[test]
fn j7_the_owner_can_repair_a_backdated_ban() {
    let mut t = town(4006);
    let (owner, bob, carl) = (t.id("owner"), t.id("bob"), t.id("carl"));
    let server = t.core("bob").server_identity().unwrap();
    for id in [bob, carl] {
        t.core("owner").set_role(id, Role::Admin).unwrap();
        t.settle();
    }
    let old = t.heads();
    let link = t.c.invite(None).unwrap();
    t.c.join("dora", &link, None).unwrap();
    t.settle();
    let dora = t.id("dora");
    t.core("carl").create_channel("carls", false).unwrap();
    t.settle();
    t.steps_of(pooch_sync::GRACE as u32 + 1);
    let key = t.device_of("bob");
    // Of a person, the server's door takes it: Bob may have been offline.
    let of_carl = t.signed(&key, bob, old.clone(), 1, ban(carl));
    t.c.host.take_in(of_carl.bytes()).unwrap();
    let has = |t: &Town, name: &str| {
        let state = t.c.host.store().membership().state();
        state.channels.values().any(|c| c.name == name)
    };
    // What Carl did is void. Dora is in by the server's word, so she stays.
    assert!(!t.is_member(&carl) && !has(&t, "carls"));
    assert!(t.is_member(&dora));
    // The same about the server does nothing, even past its door: it is in,
    // and so is whom it let in.
    t.forge(&key, bob, old.clone(), 2, ban(server));
    assert!(t.is_member(&dora) && t.is_member(&server));
    assert!(!t.is_member(&carl) && !has(&t, "carls"));

    let owners = t.device_of("owner");
    let fix = t.signed(&owners, owner, old, 3, role(bob, Role::Member));
    t.c.host.take_in(fix.bytes()).unwrap();
    for id in [dora, server, carl] {
        assert!(t.is_member(&id));
    }
    assert!(has(&t, "carls"));
    let state = t.c.host.store().membership().state();
    assert_eq!(state.role(&bob), Some(Role::Member));
    assert_eq!(state.role(&server), Some(Role::Member));
}

// ----------------------------------------------- finding 1: loose ends

impl Town {
    /// Carl adds `devices` devices and opens `dms` DMs, and each device
    /// writes `each` entries that build on nothing into each of them.
    pub(super) fn spread(&mut self, devices: u32, dms: usize, each: u32) {
        let real = self.stencil("carl");
        let (key, carl) = (self.device_of("carl"), self.id("carl"));
        let others = [self.id("owner"), self.id("bob")];
        let mut on = self.heads();
        for n in 0..devices {
            let what = device(Body::DeviceAdd, numbered(100 + n).public());
            let e = self.signed(&key, carl, on, u64::from(n), what);
            self.c.host.take_in(e.bytes()).unwrap();
            on = vec![e.id()];
        }
        let mut logs = Vec::new();
        for n in 0..dms {
            let mut members = vec![carl, others[n % 2]];
            members.sort();
            let body = Body::DmOpen(DmOpen { members });
            let e = self.signed(
                &key,
                carl,
                on,
                5000 + n as u64,
                (body.kind(), body.encode()),
            );
            self.c.host.take_in(e.bytes()).unwrap();
            on = vec![e.id()];
            logs.push(e.id());
        }
        let mut seq = 80_000;
        for log in logs {
            for n in 0..devices {
                for _ in 0..each {
                    seq += 1;
                    let e = Entry {
                        log,
                        seq,
                        parents: Vec::new(),
                        auth_heads: on.clone(),
                        ..real.clone()
                    };
                    let e = e.sign(&numbered(100 + n));
                    let _ = self.c.host.take_in(e.bytes());
                }
            }
        }
    }

    pub(super) fn all_ends(&self) -> usize {
        let all = self.c.host.node().all_heads();
        all.iter().map(|l| l.heads.len()).sum()
    }

    /// Bytes on the network in 100 ticks in which nobody does anything.
    pub(super) fn idle(&mut self) -> u64 {
        self.steps_of(200);
        let before = self.c.net.stats().bytes_sent;
        self.steps_of(100);
        self.c.net.stats().bytes_sent - before
    }
}

/// However many devices and logs there are, loose ends are counted for the
/// person. And who sits there without a word costs next to nothing.
#[test]
fn j7_ends_spread_over_devices_and_dms_stay_few() {
    let mut t = town(4007);
    t.c.host.time_is(1_000_000);
    t.spread(20, 16, 8);
    let ends = t.all_ends();
    assert!(ends < 300, "{ends} loose ends");
    t.cut("carl");
    let idle = t.idle();
    println!("{ends} loose ends, 3 people, 100 ticks: {idle} bytes");
    assert!(idle < 3 * 10_000, "{idle} bytes with nobody writing");
}

/// Nor do many people get a long list together, with one message each in
/// every thread. All of them write on.
#[test]
fn j7_ends_spread_over_people_and_threads_stay_few() {
    let mut t = town(4021);
    t.c.host.time_is(1_000_000);
    let link = t.c.invite(None).unwrap();
    let who: Vec<String> = (0..5).map(|n| format!("m{n}")).collect();
    for w in &who {
        t.c.join(w, &link, None).unwrap();
    }
    t.settle();
    assert_eq!(t.threads("carl", 300), 300);
    let logs = t.c.host.store().content_logs();
    let threads = logs.iter().filter_map(|l| match l {
        pooch_log::LogRef::Thread { thread, .. } => Some(*thread),
        _ => None,
    });
    let threads: Vec<LogId> = threads.collect();
    for w in &who {
        let (real, key) = (t.stencil(w), t.device_of(w));
        for (n, log) in threads.iter().enumerate() {
            let e = Entry {
                log: *log,
                seq: 80_000 + n as u64,
                parents: Vec::new(),
                ..real.clone()
            };
            let _ = t.c.host.take_in(e.sign(&key).bytes());
        }
    }
    let ends = t.all_ends();
    println!("5 people with a message in each of 300 threads: {ends} ends");
    assert!(ends < 300 + 5 * pooch_sync::LOOSE_ENDS + 20, "{ends}");
    for w in ["m0", "carl", "owner"] {
        assert_eq!(t.writes(w, &format!("{w} again")), Ok(()));
    }
}

/// The server's list of all ends takes more frames than the transport takes
/// at once. (The real one takes 256.) Before, the rest was dropped, and
/// whoever connected couldn't write.
#[test]
fn j7_a_long_statement_waits_for_room() {
    let mut t = town(4009);
    t.scatter(6000, true);
    t.c.net.set_queue(Some(8));
    let len = 34 * t.all_ends();
    assert!(len > 3 * pooch_transport::MAX_FRAME, "{len} bytes");
    t.steps_of(300);
    assert_eq!(t.life_goes_on(), Ok(()));
}

/// The same trick by way of others: with an agent that Bob owns, and with
/// the phone that Bob's recovery put out. Neither costs Bob anything.
#[test]
fn j7_neither_an_agent_nor_an_old_recovery_costs_bob_anything() {
    let mut t = town(4010);
    t.c.host.time_is(1_000_000);
    let bob = t.id("bob");
    let link = t.c.invite(None).unwrap();
    t.c.join("robot", &link, Some(bob)).unwrap();
    t.settle();
    let robot = t.id("robot");
    t.core("bob").certify_agent(robot, "Robot").unwrap();
    t.settle();
    let old = t.stencil("phone");
    let real = t.stencil("robot");
    let robot = t.device_of("robot");
    t.large(&robot, &real, 1000, "carl");
    t.steps_of(300);
    t.writes("bob", "not the robot").unwrap();

    let phone = t.device_of("phone");
    t.recover().unwrap();
    assert_eq!(t.put_out("phone"), Ended::Recovered);
    t.large(&phone, &old, 1000, "owner");
    t.steps_of(300);
    t.writes("new", "nor the thief").unwrap();
}

/// A stolen phone that is still in gets half of what Bob may write, so the
/// laptop can go on.
#[test]
fn j7_one_device_uses_up_half_at_most() {
    let mut t = town(4011);
    t.c.host.time_is(1_000_000);
    let real = t.stencil("phone");
    let phone = t.device_of("phone");
    t.large(&phone, &real, 1200, "phone");
    t.steps_of(400);
    assert!(t.on_the_server("phone") < 600);
    t.writes("bob", "still room").unwrap();
}

/// Whoever runs the server hears who it is, once.
#[test]
fn j7_whoever_runs_the_server_hears_who_is_at_the_limit() {
    let mut t = town(4012);
    let mut time = 1_000_000;
    t.c.host.time_is(time);
    let real = t.stencil("phone");
    let phone = t.device_of("phone");
    // Carl hands in what the phone signed: it is about Carl.
    t.large(&phone, &real, 600, "carl");
    let carl = t.id("carl");
    let said = |t: &mut Town, steps: u32| {
        t.steps_of(steps);
        let mut n = 0;
        while let Some(e) = t.c.host.next_event() {
            if let crate::host::HostEvent::AtLimit { identity, .. } = e {
                assert_eq!(identity, carl);
                n += 1;
            }
        }
        n
    };
    assert_eq!(said(&mut t, 400), 1);
    for _ in 0..5 {
        time += 700;
        t.c.host.time_is(time);
        assert_eq!(said(&mut t, 60), 0, "still the same hour");
    }
    time += 72_000;
    t.c.host.time_is(time);
    // What came back in that hour is used up again first.
    t.large(&phone, &real, 1500, "carl");
    assert_eq!(said(&mut t, 600), 1);
}

/// The key log has a small allowance of its own. Nobody sees what is in it,
/// and nothing in it can be deleted.
#[test]
fn j7_the_key_log_has_its_own_limit() {
    let mut t = town(4013);
    t.c.host.time_is(1_000_000);
    let key = t.device_of("carl");
    let mine = |t: &Town| {
        let all = t.c.host.store().key_entries();
        let of = |e: &&&SignedEntry| e.entry().device == key.public();
        all.iter().filter(of).count() as u64
    };
    let real = {
        let all = t.c.host.store().key_entries();
        let of = all.iter().find(|e| e.entry().device == key.public());
        of.unwrap().entry().clone()
    };
    let before = mine(&t);
    let mut on = real.parents.clone();
    let mut points = 0;
    for n in 0..pooch_sync::KEY_BURST {
        let e = Entry {
            seq: 90_000 + n,
            parents: on.clone(),
            ..real.clone()
        };
        let e = e.sign(&key);
        if t.c.host.take_in(e.bytes()).is_err() {
            break;
        }
        points += 1 + e.bytes().len() as u64 / 1024;
        on = vec![e.id()];
    }
    let taken = mine(&t) - before;
    println!("{taken} key entries, {points} points");
    assert!(points <= pooch_sync::KEY_BURST / 2 + 10, "{points}");
    assert!(taken > 500, "{taken}");
    assert_eq!(t.life_goes_on(), Ok(()));
    t.writes("carl", "messages are something else").unwrap();
}

/// What honest devices need of that while people join: prints it. Everybody
/// has a DM with whoever is there already.
#[test]
fn j7_people_who_join_need_little_of_the_key_log() {
    let mut t = town(4014);
    let link = t.c.invite(None).unwrap();
    let owner = t.id("owner");
    let count = |t: &Town| {
        let mut n: std::collections::BTreeMap<PublicKey, usize> = Default::default();
        for e in t.c.host.store().key_entries() {
            *n.entry(e.entry().device).or_default() += 1 + e.bytes().len() / 1024;
        }
        n
    };
    let before = count(&t);
    let people = 10;
    for n in 0..people {
        let name = format!("m{n}");
        t.c.join(&name, &link, None).unwrap();
        t.settle();
        let (dm, _) = t.core(&name).open_dm(&[owner]).unwrap();
        t.settle();
        t.say_in(&name, dm, "hello");
    }
    let server = t.c.host.node().last_statement().unwrap().device;
    let after = count(&t);
    let used = after.iter().filter(|(d, _)| **d != server);
    let used = used.map(|(d, n)| n - before.get(d).copied().unwrap_or(0));
    let most = used.max().unwrap();
    println!("{people} people join, each with a DM: {most} points for the busiest device");
    // Ten times as many people, and ten times that to spare.
    assert!(
        100 * most as u64 <= 10 * pooch_sync::KEY_BURST / 2,
        "{most}"
    );
    assert_eq!(t.c.host.node().stats().kept_out, 0);
}

/// Carl's tablet, added by a phone at the moment he removed it. What it
/// writes was allowed by what it cites, and to find that out takes as long
/// as opening the community. So it costs as much as junk.
#[test]
fn j7_looking_back_costs_as_much_as_junk() {
    let mut t = town(4015);
    t.c.host.time_is(1_000_000);
    let real = t.stencil("carl");
    let (laptop, carl) = (t.device_of("carl"), t.id("carl"));
    let (phone, tablet) = (numbered(11), numbered(12));
    let mut n = 0;
    let mut change = |t: &mut Town, key: &SigningKey, on: Vec<EntryId>, what: What| {
        n += 1;
        let e = t.signed(key, carl, on, n, what);
        t.c.host.take_in(e.bytes()).unwrap();
        e.id()
    };
    let heads = t.heads();
    let on = change(
        &mut t,
        &laptop,
        heads,
        device(Body::DeviceAdd, phone.public()),
    );
    let mut old = vec![on];
    for n in 0..300 {
        let last = old[old.len() - 1];
        old.push(change(&mut t, &laptop, vec![last], named(&format!("{n}"))));
    }
    let gone = device(Body::DeviceRemove, phone.public());
    let last = old[old.len() - 1];
    change(&mut t, &laptop, vec![last], gone);
    let x = change(
        &mut t,
        &phone,
        vec![on],
        device(Body::DeviceAdd, tablet.public()),
    );
    // Each entry builds on the one before, so that none is a loose end.
    let mut parents = real.parents.clone();
    let mut write = |t: &mut Town, seq: u64, auth_heads: Vec<EntryId>| {
        let e = Entry {
            seq,
            auth_heads,
            parents: parents.clone(),
            ..real.clone()
        };
        let e = e.sign(&tablet);
        let taken = t.c.host.take_in(e.bytes()).is_ok();
        if taken {
            parents = vec![e.id()];
        }
        taken
    };
    // The same question again and again costs once.
    for n in 0..200 {
        assert!(write(&mut t, n, vec![x]));
    }
    // A new one each time doesn't.
    let mut taken = 0;
    for (n, h) in old.iter().enumerate() {
        let mut at = vec![x, *h];
        at.sort();
        taken += u32::from(write(&mut t, 1000 + n as u64, at));
    }
    assert!((200..260).contains(&taken), "{taken}");
    assert!(!write(&mut t, 5000, vec![x]), "used up");
}

/// Everything at once: Carl has 100 devices and 32 DMs, thousands of junk
/// entries, and Bob's old tablet. Life goes on, also after a restart of the
/// server and of an app.
#[test]
fn j7_everything_at_once() {
    let mut t = town(4016);
    t.c.host.time_is(1_000_000);
    t.c.link_device("tablet", "bob").unwrap();
    t.settle();
    let real = t.stencil("tablet");
    let (tablet, bob) = (t.device_of("tablet"), t.id("bob"));
    let old = t.heads();
    t.remove("bob", tablet.public());
    assert_eq!(t.put_out("tablet"), Ended::DeviceRemoved);
    t.settle();
    let start = std::time::Instant::now();
    // (Before the flood: after it the server takes nothing of Carl's that
    // leaves another loose end, and if a step takes some seconds, his app
    // has such things. They wouldn't get to be the same again.)
    let hi = t.stencil("carl");
    t.spread(100, 32, 2);
    t.scatter_like(&hi, 1000, false);
    t.large(&tablet, &real, 700, "carl");
    let mut on = old;
    for n in 0..600 {
        let e = t.signed(&tablet, bob, on.clone(), n, named(&format!("not Bob {n}")));
        t.core("carl").receive_unanchored(e.bytes());
        on = vec![e.id()];
    }
    t.steps_of(300);
    println!("all of it handed in: {:?}", start.elapsed());
    let start = std::time::Instant::now();
    assert_eq!(t.life_goes_on(), Ok(()));
    println!("life goes on: {:?}", start.elapsed());
    let start = std::time::Instant::now();
    t.c.restart_host().unwrap();
    t.c.host.time_is(1_100_000);
    t.c.restart("owner").unwrap();
    t.c.run_until(MAX, |c| c.ready("owner") && c.ready("new"))
        .unwrap();
    println!("a restart of both: {:?}", start.elapsed());
    t.writes("new", "after the restart").unwrap();
    let carl = t.id("carl");
    let with = crate::moderation::BanWith::default();
    let ban = t.core("owner").ban_member(carl, with).unwrap();
    assert!(t.taken_within(&ban, 200));
    assert!(!t.is_member(&carl));
    t.writes("new", "and he is gone").unwrap();
    let idle = t.idle();
    println!("{} loose ends, 100 ticks: {idle} bytes", t.all_ends());
    assert!(idle < 100_000, "{idle}");
}

/// What sitting there costs with 1,000 threads and 10 members.
#[test]
#[ignore = "measures"]
fn how_much_an_idle_community_sends() {
    let mut t = town(4008);
    let link = t.c.invite(None).unwrap();
    for n in 0..6 {
        t.c.join(&format!("m{n}"), &link, None).unwrap();
    }
    let general = t.general;
    // (One device can't start more than 500 threads at once.)
    for n in 0..1000 {
        let who = ["bob", "carl", "owner"][n % 3];
        t.c.wait_can_post(who, &general, MAX).unwrap();
        let core = t.core(who);
        let root = core.say(general, &format!("message {n}")).unwrap();
        let title = format!("Thread {n}");
        let open = Body::ThreadOpen(pooch_wire::body::ThreadOpen { root, title });
        let thread = core.sign_and_add(Some(general), &open).unwrap();
        core.say(thread, "a reply").unwrap();
        if n % 20 == 0 {
            t.c.step().unwrap();
        }
    }
    t.c.settle(20_000).unwrap();
    let start = std::time::Instant::now();
    let idle = t.idle();
    let per_second = idle as f64 / 5.0;
    println!(
        "1,000 threads, {} apps, nobody writes: {per_second:.0} bytes a second in all ({:?})",
        t.c.nodes.len(),
        start.elapsed()
    );
}
