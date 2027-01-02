//! Rules and limits that could be turned against the people they are for:
//! a ban of the server by a detour, loose ends that multiply with devices,
//! an old statement of the server, and an app that signs more than the
//! server takes.

use pooch_sync::{HeadsStatement, LocalError, Message as Sync, NotTaken, StatementDelta};
use pooch_wire::Kind;
use pooch_wire::body::{Ban, MemberAdd, MemberRemove, RoleSet, ServerList, ThreadOpen, Unban};

use super::*;
use crate::control::CH_SYNC;

mod lists;
mod voids;

fn what(body: &Body) -> (Kind, Vec<u8>) {
    (body.kind(), body.encode())
}

fn ban(target: IdentityId) -> Body {
    Body::Ban(Ban {
        target,
        reason: None,
    })
}

fn role(target: IdentityId, role: Role) -> Body {
    Body::RoleSet(RoleSet { target, role })
}

fn remove(target: IdentityId) -> Body {
    Body::MemberRemove(MemberRemove { target })
}

fn unban(target: IdentityId) -> Body {
    Body::Unban(Unban { target })
}

fn add(identity: IdentityId) -> Body {
    Body::MemberAdd(MemberAdd { identity })
}

fn list(server: IdentityId) -> Body {
    Body::ServerList(ServerList {
        servers: vec![server],
    })
}

// ------------------------------------------------------ the server's door

/// Nobody but the owner says which server comes first, and the server
/// doesn't take it from anybody else.
#[test]
fn an_admin_cant_change_the_server_list() {
    let mut t = town(4100);
    let bob = t.id("bob");
    let server = t.core("bob").server_identity().unwrap();
    t.core("owner").set_role(bob, Role::Admin).unwrap();
    t.settle();
    let e = t.signed(&t.device_of("bob"), bob, t.heads(), 1, what(&list(bob)));
    let r = t.c.host.take_in(e.bytes());
    assert!(format!("{r:?}").contains("OtherServer"), "{r:?}");
    t.core("bob").receive_unanchored(e.bytes());
    t.steps_of(100);
    assert!(!t.c.host.store().contains(&e.id()));
    // Nor does it count for a member who got it some other way.
    t.hand_all("carl");
    t.core("carl").receive_unanchored(e.bytes());
    for who in ["bob", "carl"] {
        let state = t.core(who).state();
        assert_eq!(state.servers, [server], "{who}");
    }
    // The others go on.
    t.writes("owner", "all is well").unwrap();
}

/// Everything that says whether somebody is in, and as what.
fn standing(target: IdentityId) -> [Body; 7] {
    [
        role(target, Role::Member),
        role(target, Role::Mod),
        role(target, Role::Admin),
        ban(target),
        remove(target),
        unban(target),
        add(target),
    ]
}

/// Dora joins, and then the owner does `first`, which is theirs to do. A ban
/// of the server as if from before Dora joined isn't taken all the same:
/// not from Bob, an admin, and not from a stolen device of the owner's. She
/// would never have been a member.
fn no_detour(seed: u64, first: impl Fn(&Town, IdentityId) -> Body) {
    let mut t = town(seed);
    let bob = t.id("bob");
    let server = t.core("bob").server_identity().unwrap();
    t.core("owner").set_role(bob, Role::Admin).unwrap();
    t.settle();
    let old = t.heads();
    let dora = t.dora_joins();
    let body = first(&t, server);
    // (Past the door, which doesn't take every one of these.)
    let (key, owner, on) = (t.device_of("owner"), t.id("owner"), t.heads());
    t.forge(&key, owner, on, 1, what(&body));
    t.steps_of(pooch_sync::GRACE as u32 + 1);
    let ways = [role(server, Role::Member), ban(server), remove(server)];
    let signers = [
        ("bob", NotTaken::NeverCounted),
        ("owner", NotTaken::HasntSeen),
    ];
    for (who, why) in signers {
        for (n, body) in ways.iter().enumerate() {
            let said = t.door_says(who, old.clone(), body);
            assert!(t.has_member(&dora), "{who} {n}: Dora never was a member");
            assert_eq!(said, Some(why), "{who} {n}");
        }
    }
}

#[test]
fn no_old_ban_of_the_server_after_a_change_of_the_list() {
    no_detour(4101, |t, _| list(t.id("carl")));
}

#[test]
fn no_old_ban_of_the_server_after_a_demotion() {
    no_detour(4102, |_, server| role(server, Role::Member));
}

#[test]
fn no_old_ban_of_the_server_after_a_ban() {
    no_detour(4103, |_, server| ban(server));
}

/// A town in which Bob and Carl are admins. Carl may be Bob as well: an
/// admin can invite himself again and give that identity his role.
fn two_admins(seed: u64) -> (Town, IdentityId) {
    let mut t = town(seed);
    for who in ["bob", "carl"] {
        let id = t.id(who);
        t.core("owner").set_role(id, Role::Admin).unwrap();
        t.settle();
    }
    let server = t.core("bob").server_identity().unwrap();
    (t, server)
}

/// The same with Eve, a third.
fn three_admins(seed: u64) -> (Town, IdentityId) {
    let (mut t, server) = two_admins(seed);
    let eve = t.eve_joins();
    t.core("owner").set_role(eve, Role::Admin).unwrap();
    t.settle();
    (t, server)
}

impl Town {
    /// Why the server doesn't take `body`, signed by `who` on `parents`.
    fn door_says(&mut self, who: &str, parents: Vec<EntryId>, body: &Body) -> Option<NotTaken> {
        let e = self.signed(&self.device_of(who), self.id(who), parents, 1, what(body));
        match self.c.host.take_in(e.bytes()) {
            Ok(()) => None,
            Err(LocalError::NotTaken(why)) => Some(why),
            Err(other) => panic!("{other:?}"),
        }
    }

    /// Whether the server takes it.
    fn takes(&mut self, who: &str, parents: Vec<EntryId>, body: &Body) -> bool {
        self.door_says(who, parents, body).is_none()
    }

    fn role_of(&self, id: &IdentityId) -> Option<Role> {
        self.c.host.store().membership().state().role(id)
    }

    /// The owner lets the server back in, however it was put out.
    fn owner_restores(&mut self, server: IdentityId) {
        let has = |t: &Town| t.c.host.store().membership().state();
        if has(self).is_banned(&server) {
            assert!(self.takes("owner", self.heads(), &unban(server)));
        }
        if !has(self).is_member(&server) {
            assert!(self.takes("owner", self.heads(), &add(server)));
        }
        assert_eq!(self.role_of(&server), Some(Role::Member));
    }

    fn eve_joins(&mut self) -> IdentityId {
        let link = self.c.invite(None).unwrap();
        self.c.join("eve", &link, None).unwrap();
        self.settle();
        self.id("eve")
    }

    /// Dora joins, and then a while goes by.
    fn dora_joins(&mut self) -> IdentityId {
        self.settle();
        let link = self.c.invite(None).unwrap();
        self.c.join("dora", &link, None).unwrap();
        self.settle();
        self.steps_of(pooch_sync::GRACE as u32 + 1);
        self.id("dora")
    }

    fn has_member(&self, id: &IdentityId) -> bool {
        self.c.host.store().membership().state().is_member(id)
    }
}

type About = fn(IdentityId) -> Body;

/// The server lets everybody in, so what counts about it must never fall
/// with whoever said it, and nobody can ban the owner. An admin can neither
/// put the server out, though he has seen everything, nor let it back in
/// after the owner did. A ban of that admin as if from before then touches
/// nobody whom the server let in.
#[test]
fn only_the_owner_says_whether_the_server_is_in() {
    // What puts it out, and what gets it back from there.
    let ways: [(About, About); 2] = [(ban, unban), (remove, add)];
    for (n, (out, back)) in ways.into_iter().enumerate() {
        let (mut t, server) = two_admins(4112 + n as u64);
        let said = t.door_says("bob", t.heads(), &out(server));
        assert_eq!(said, Some(NotTaken::NeverCounted), "way {n} out");
        assert_eq!(t.role_of(&server), Some(Role::Member));
        assert!(t.takes("owner", t.heads(), &out(server)), "way {n}");
        assert_eq!(t.role_of(&server), None);
        let between = t.heads();
        let said = t.door_says("carl", t.heads(), &back(server));
        assert_eq!(said, Some(NotTaken::NeverCounted), "way {n} back");
        t.owner_restores(server);
        let dora = t.dora_joins();
        let carl = t.id("carl");
        assert!(t.takes("bob", between, &ban(carl)), "that is Bob's to do");
        assert!(!t.has_member(&carl));
        assert!(t.has_member(&dora), "Dora never was a member");
    }
}

/// Somebody with the owner's device gives the server the role that it has
/// anyway. That changes nothing where it is written, but by the rules it is
/// the kind of entry that undoes what its target did without having seen it.
/// So the door wants it to have seen everything, as with a ban.
#[test]
fn no_demotion_that_changes_nothing_yet() {
    let (mut t, server) = two_admins(4115);
    let demotion = role(server, Role::Member);
    assert!(t.takes("owner", t.heads(), &demotion));
    let demoted = t.heads();
    let dora = t.dora_joins();
    let said = t.door_says("owner", demoted, &demotion);
    assert_eq!(said, Some(NotTaken::HasntSeen));
    assert!(t.has_member(&dora));
    assert_eq!(t.role_of(&server), Some(Role::Member));
}

/// Three admins, who can be one person. Bob puts the server out, having seen
/// everything. Carl bans Bob as if before that, and Dora joins. Then Eve bans
/// Carl in the same way, and what Bob did counts again. What he said about
/// the server never does.
#[test]
fn three_admins_cant_undo_what_the_server_did() {
    let ways: [About; 2] = [ban, remove];
    for (n, out) in ways.into_iter().enumerate() {
        let (mut t, server) = three_admins(4120 + n as u64);
        let before = t.heads();
        let (bob, carl) = (t.id("bob"), t.id("carl"));
        let said = t.door_says("bob", before.clone(), &out(server));
        assert!(t.takes("carl", before.clone(), &ban(bob)));
        assert_eq!(t.role_of(&server), Some(Role::Member));
        let dora = t.dora_joins();
        assert!(t.takes("eve", before, &ban(carl)));
        assert!(t.has_member(&dora), "way {n}: Dora never was a member");
        assert_eq!(said, Some(NotTaken::NeverCounted), "way {n}");
    }
}

/// Two admins ban Dora at once, and each lifts their own ban and lets her in.
/// Then one of them lifts theirs once more. She is out, as nobody who let her
/// in had seen both bans, until somebody lets her in again. (The same as
/// `two_returns_that_each_know_one_ban` in `pooch-auth`, which works it out
/// in the way for long logs. Here it is the one for short ones.)
#[test]
fn a_late_word_that_lifts_a_ban_puts_out_who_came_back_twice() {
    let (mut t, _) = two_admins(4123);
    let dora = t.dora_joins();
    let on = t.heads();
    let signed = |t: &mut Town, who: &str, ts: u64, on: &[EntryId], body: Body| {
        let (key, id) = (t.device_of(who), t.id(who));
        t.forge(&key, id, on.to_vec(), ts, what(&body))
    };
    let b1 = signed(&mut t, "bob", 1, &on, ban(dora));
    let b2 = signed(&mut t, "carl", 1, &on, ban(dora));
    for (who, ban) in [("bob", b1), ("carl", b2)] {
        let lifted = signed(&mut t, who, 1, &[ban], unban(dora));
        signed(&mut t, who, 1, &[lifted], add(dora));
    }
    assert!(t.has_member(&dora));
    let first = signed(&mut t, "bob", 1, &[b1], unban(dora));
    let again = signed(&mut t, "bob", 2, &[b1], unban(dora));
    assert_ne!(first, again);
    assert!(!t.has_member(&dora));
    let on = t.heads();
    signed(&mut t, "carl", 2, &on, add(dora));
    assert!(t.has_member(&dora));
}

/// The same with a role instead of the first ban: Eve is an admin by Carl's
/// word, bans the server, and is no admin while Carl is banned.
#[test]
fn nobody_whose_role_comes_and_goes_undoes_what_the_server_did() {
    let (mut t, server) = two_admins(4122);
    let eve = t.eve_joins();
    let (bob, carl) = (t.id("bob"), t.id("carl"));
    let before = t.heads();
    assert!(t.takes("carl", before.clone(), &role(eve, Role::Admin)));
    let given = t.heads();
    let said = t.door_says("eve", given.clone(), &ban(server));
    assert!(t.takes("bob", before, &ban(carl)));
    assert_eq!(t.role_of(&server), Some(Role::Member));
    let dora = t.dora_joins();
    t.takes("eve", given, &ban(bob));
    assert!(t.has_member(&dora), "Dora never was a member");
    assert_eq!(said, Some(NotTaken::NeverCounted));
}

/// What an old ban of a human admin does, as the documents say it. Passes
/// without the fix. What Carl did is void: his channel, the role he gave,
/// and that he lifted Dora's ban, though the server let her in again. Who
/// came by an invite stays, because that is the server's word.
#[test]
fn an_old_ban_of_an_admin_voids_what_he_did_and_no_more() {
    let (mut t, _) = two_admins(4124);
    let dora = t.dora_joins();
    let eve = t.eve_joins();
    let with = crate::moderation::BanWith::default();
    t.core("owner").ban_member(dora, with).unwrap();
    assert_eq!(t.put_out("dora"), Ended::Banned);
    t.settle();
    let before = t.heads();
    t.core("carl").unban_member(dora).unwrap();
    t.core("carl").set_role(eve, Role::Mod).unwrap();
    let plans = t.core("carl").create_channel("plans", false).unwrap();
    t.settle();
    let link = t.c.invite(None).unwrap();
    t.c.rejoin("dora", &link).unwrap();
    t.c.join("finn", &link, None).unwrap();
    t.settle();
    let finn = t.id("finn");
    assert!(t.has_member(&dora) && t.has_member(&finn));
    t.steps_of(pooch_sync::GRACE as u32 + 1);
    let carl = t.id("carl");
    assert!(t.takes("bob", before, &ban(carl)));
    let state = t.c.host.store().membership().state();
    assert!(!state.is_member(&carl) && !state.is_member(&dora));
    assert!(!state.channels.contains_key(&plans));
    assert_eq!(state.role(&eve), Some(Role::Member));
    assert_eq!(state.role(&finn), Some(Role::Member));
}

impl Town {
    /// `who`'s app refuses to sign `body`, because it is about the server.
    fn wont_sign(&mut self, who: &str, body: &Body) {
        let len = self.core(who).store().len();
        let r = self.core(who).sign_and_add(None, body);
        let words = r.expect_err("signed").to_string();
        assert!(words.contains("own server"), "{who} {body:?}: {words}");
        assert_eq!(self.core(who).store().len(), len);
    }
}

/// The app never signs what the server's door refuses, whichever way it is
/// asked to: everything it writes later would be refused too. And the
/// owner's app doesn't put the server out, nor give it a role.
#[test]
fn an_app_leaves_the_servers_membership_to_the_owner() {
    let (mut t, server) = two_admins(4116);
    for body in standing(server) {
        t.wont_sign("bob", &body);
    }
    t.writes("bob", "still here").unwrap();
    let [member, moderator, admin, out, remove, back, again] = standing(server);
    for body in [&member, &moderator, &admin, &out, &remove] {
        t.wont_sign("owner", body);
    }
    // Somebody with the owner's device and a modified app.
    assert!(t.takes("owner", t.heads(), &out));
    t.steps_of(400);
    t.wont_sign("bob", &back);
    // The owner's word is taken, over the network too.
    t.core("owner").sign_and_add(None, &back).unwrap();
    t.core("owner").sign_and_add(None, &again).unwrap();
    t.steps_of(400);
    assert_eq!(t.role_of(&server), Some(Role::Member));
    let dora = t.dora_joins();
    assert!(t.has_member(&dora));
}

/// A server that means harm bans Bob while he bans it. Neither counts, so
/// both go on, and nobody asks the owner about it. Their app doesn't put the
/// server out by way of that question either. (An honest server signs no
/// ban, and doesn't take Bob's.)
#[test]
fn the_owner_isnt_asked_about_the_server_and_an_admin() {
    let (mut t, server) = two_admins(4123);
    let (at, bob) = (t.heads(), t.id("bob"));
    let own = t.c.host.profile().device.duplicate();
    t.forge(&own, server, at.clone(), 1, what(&ban(bob)));
    t.forge(&t.device_of("bob"), bob, at, 2, what(&ban(server)));
    t.steps_of(400);
    assert_eq!(t.core("owner").reviews(), []);
    for who in ["owner", "bob"] {
        let state = t.core(who).state();
        assert_eq!(state.role(&bob), Some(Role::Admin), "{who}");
        assert_eq!(state.role(&server), Some(Role::Member), "{who}");
    }
    t.core("owner").decide(server, true).unwrap_err();
}

// ------------------------------------------------------------ loose ends

/// A hundred devices that each write one thing into each of 32 DMs. The
/// server's list of all ends is as long as that of one device.
#[test]
fn ends_dont_multiply_by_devices() {
    let mut t = town(4104);
    t.c.host.time_is(1_000_000);
    t.spread(100, 32, 1);
    let ends = t.all_ends();
    println!("{ends} loose ends from 100 devices in 32 DMs");
    assert!(ends < 300, "{ends}");
}

/// Four devices of Bob's are offline at once, and he writes on each of them
/// in 30 threads. All of it arrives when they are back.
#[test]
fn several_devices_that_were_offline_lose_nothing() {
    let mut t = town(4105);
    t.c.host.time_is(1_000_000);
    let general = t.general;
    for more in ["tablet", "desk"] {
        t.c.link_device(more, "bob").unwrap();
        t.settle();
    }
    let mut threads = Vec::new();
    for n in 0..30 {
        t.c.wait_can_post("owner", &general, MAX).unwrap();
        let core = t.core("owner");
        let root = core.say(general, &format!("message {n}")).unwrap();
        let title = format!("Thread {n}");
        let open = Body::ThreadOpen(ThreadOpen { root, title });
        threads.push(core.sign_and_add(Some(general), &open).unwrap());
    }
    t.settle();
    let devices = ["bob", "phone", "tablet", "desk"];
    for who in devices {
        t.c.wait_can_post(who, &general, MAX).unwrap();
        t.cut(who);
    }
    let mut said = Vec::new();
    for who in devices {
        for log in &threads {
            said.push(t.core(who).say(*log, &format!("from the {who}")).unwrap());
        }
    }
    for who in devices {
        t.c.reconnect(who);
    }
    t.steps_of(400);
    let s = t.c.host.store();
    let missing = said.iter().filter(|id| !s.contains(id)).count();
    assert_eq!(missing, 0, "of {}", said.len());
    assert_eq!(t.c.host.node().stats().kept_out, 0);
}

// ------------------------------- a removal built on an old statement

impl Town {
    /// `who`'s app starts again and is connected to a server that repeats
    /// `old`, a statement from long ago. What it hands over when it removes
    /// `gone`.
    fn removal_at(&mut self, who: &str, old: &HeadsStatement, gone: PublicKey) -> SignedEntry {
        self.c.restart(who).unwrap();
        let genesis = self.c.host.store().community();
        let genesis = self.c.host.store().get(&genesis).unwrap().bytes().to_vec();
        let community = self.c.host.store().community();
        let identity = self.id(who);
        let core = self.core(who);
        let server = core.server_peer();
        let hello = Sync::Hello {
            community,
            role: pooch_sync::Role::Server,
            direct: true,
        };
        let stated = Sync::Statement(Box::new(StatementDelta::new(old, None)));
        let sync = |m: &Sync| [vec![CH_SYNC], m.encode()].concat();
        let welcome = Control::Welcome {
            genesis,
            statement_key: old.device,
            identity,
            mls_welcome: Vec::new(),
        };
        core.handle(TransportEvent::PeerUp {
            peer: server,
            inbound: false,
        });
        for bytes in [welcome.to_frame(), sync(&hello), sync(&stated)] {
            let frame = Frame::new(bytes).unwrap();
            core.handle(TransportEvent::Frame {
                from: server,
                frame,
            });
        }
        assert_eq!(*core.auth(), AuthState::Ready);
        assert_eq!(core.node().statements().count(), 1);
        core.drain().unwrap();
        core.remove_device(&gone, OnPurpose::default()).unwrap();
        let outs = core.drain().unwrap();
        let mut entries = outs.iter().filter_map(|o| match o {
            Out::Send { bytes, .. } if bytes[0] == CH_CONTROL => {
                match Control::decode(&bytes[1..]) {
                    Ok(Control::RemoveDevice { entry }) => Some(entry),
                    _ => None,
                }
            }
            _ => None,
        });
        SignedEntry::decode(&entries.next().expect("a removal")).unwrap()
    }
}

/// Bob replaces his phone. A server that repeats an old statement can't
/// make him void what he did with it since.
#[test]
fn a_removal_never_voids_what_this_app_knows() {
    let mut t = town(4106);
    let (bob, phone) = (t.id("bob"), t.key("phone"));
    t.core("owner").set_role(bob, Role::Admin).unwrap();
    t.settle();
    let old = t.c.host.node().last_statement().unwrap().clone();
    let made = t.core("phone").create_channel("plans", false).unwrap();
    t.settle();
    let e = t.removal_at("bob", &old, phone);
    let view = t.c.host.store().membership();
    let past = view.closure(&e.entry().parents);
    let at = view.graph().idx(&made).unwrap();
    assert!(past.contains(at), "the channel would be void");
    assert_eq!(view.voided_by_removal(&e), []);
}

/// The same with a device that didn't exist yet when that was stated: what
/// it signs on those heads never counts.
#[test]
fn a_removal_by_a_newer_device_counts() {
    let mut t = town(4107);
    let phone = t.key("phone");
    let old = t.c.host.node().last_statement().unwrap().clone();
    t.c.link_device("laptop", "bob").unwrap();
    t.settle();
    let e = t.removal_at("laptop", &old, phone);
    let view = t.c.host.store().membership();
    assert!(view.counted_when_signed(&e));
}

/// With an honest server it still builds on what the server has, so it
/// doesn't wait for changes that are stuck.
#[test]
fn a_removal_builds_on_what_the_server_has() {
    let mut t = town(4108);
    let phone = t.key("phone");
    let now = t.c.host.node().last_statement().unwrap().clone();
    let c = t.c.host.store().community();
    t.cut("bob");
    t.core("bob").set_profile("Robert", None).unwrap();
    let e = t.removal_at("bob", &now, phone);
    assert_eq!(e.entry().parents, now.heads_of(&c));
}

// ------------------------------------ an app that signs more than it may

/// While the server hasn't confirmed 20 changes, the app signs no more, and
/// says why. Otherwise everything that comes after them, messages too,
/// would wait behind hundreds.
#[test]
fn the_app_waits_with_changes_while_many_are_unconfirmed() {
    let mut t = town(4109);
    t.cut("bob");
    let most = crate::member::MAX_UNCONFIRMED;
    for n in 0..most {
        t.core("bob")
            .set_profile(&format!("Bob {n}"), None)
            .unwrap();
    }
    let r = t.core("bob").set_profile("one more", None);
    let Err(CoreError::NotReady(words)) = r else {
        panic!("{r:?}");
    };
    assert!(
        words.contains("hasn't confirmed your last 20 changes"),
        "{words}"
    );
    // What he writes is no change, and a stolen phone has to go.
    let general = t.general;
    t.core("bob").say(general, "hello").unwrap();
    let phone = t.key("phone");
    t.remove("bob", phone);
    // Not forgotten when the app starts again.
    t.steps_of(5);
    t.c.restart("bob").unwrap();
    let r = t.core("bob").set_profile("one more", None);
    assert!(matches!(r, Err(CoreError::NotReady(_))), "{r:?}");
    t.c.reconnect("bob");
    assert_eq!(t.put_out("phone"), Ended::DeviceRemoved);
    t.settle();
    t.core("bob").set_profile("Robert", None).unwrap();
    t.writes("bob", "all is well").unwrap();
}

/// The code still works for somebody whose device is waiting.
#[test]
fn a_code_works_while_changes_are_unconfirmed() {
    let mut t = town(4110);
    t.cut("bob");
    for n in 0..crate::member::MAX_UNCONFIRMED {
        t.core("bob")
            .set_profile(&format!("Bob {n}"), None)
            .unwrap();
    }
    assert!(t.core("bob").set_profile("one more", None).is_err());
    t.recover().unwrap();
    t.core("new").set_profile("Robert", None).unwrap();
    t.writes("new", "me again").unwrap();
}

/// A restricted channel takes two changes. If there is room for only one
/// more, the first alone would make a channel that is open to everybody.
#[test]
fn a_restricted_channel_is_made_whole_or_not_at_all() {
    let mut t = town(4117);
    let bob = t.id("bob");
    t.core("owner").set_role(bob, Role::Admin).unwrap();
    t.settle();
    t.cut("bob");
    for n in 1..crate::member::MAX_UNCONFIRMED {
        t.core("bob")
            .set_profile(&format!("Bob {n}"), None)
            .unwrap();
    }
    let r = t.core("bob").create_channel("plans", true);
    assert!(matches!(r, Err(CoreError::NotReady(_))), "{r:?}");
    assert!(t.core("bob").channel("plans").is_err(), "open to everybody");
    // There is room for one that is meant to be open.
    t.core("bob").create_channel("open", false).unwrap();
    t.c.reconnect("bob");
    t.settle();
    let plans = t.core("bob").create_channel("plans", true).unwrap();
    t.settle();
    let state = t.c.host.store().membership().state();
    assert_eq!(state.channels[&plans].members, Some(vec![bob]));
}

/// Once the server's chain has forked, no statement of it confirms anything
/// any more. The app doesn't wait for one then.
#[test]
fn a_forked_server_doesnt_stop_the_app_from_signing() {
    let mut t = town(4118);
    let last = t.c.host.node().last_statement().unwrap().clone();
    let key = t.c.host.profile().device.duplicate();
    let logs: Vec<_> = last.logs.iter().map(|l| (**l).clone()).collect();
    for prev in [Some(last.id()), last.prev] {
        let (c, seq) = (last.community, last.seq + 1);
        let s = HeadsStatement::sign(&key, c, last.signer, seq, prev, logs.clone());
        let stated = Sync::Statement(Box::new(StatementDelta::new(&s, None)));
        let frame = Frame::new([vec![CH_SYNC], stated.encode()].concat()).unwrap();
        let from = t.core("bob").server_peer();
        t.core("bob").handle(TransportEvent::Frame { from, frame });
    }
    assert!(!t.core("bob").node().fork_proofs().is_empty());
    t.cut("bob");
    for n in 0..crate::member::MAX_UNCONFIRMED + 5 {
        let name = format!("Bob {n}");
        t.core("bob").set_profile(&name, None).unwrap();
    }
}

/// The server has another device, for instance the one it had before, and
/// that one contradicts itself. Nothing that the server says about the order
/// counts then, so the admins' apps say it, though the server is there.
#[test]
fn the_admins_step_in_when_any_device_of_the_server_lies() {
    let (mut t, server) = two_admins(4125);
    let old = SigningKey::from_seed([125; 32]);
    let device = old.public();
    let add = Body::DeviceAdd(pooch_wire::body::DeviceChange { device });
    let key = t.c.host.profile().device.duplicate();
    let e = t.signed(&key, server, t.heads(), 1, what(&add));
    t.c.host.take_in(e.bytes()).unwrap();
    t.settle();
    t.steps_of(60);
    assert!(t.core("bob").node().last_statement().is_none());
    let last = t.c.host.node().last_statement().unwrap().clone();
    let logs: Vec<_> = last.logs.iter().map(|l| (**l).clone()).collect();
    let from = t.core("bob").server_peer();
    let community = last.community;
    let less = logs.iter().filter(|l| l.log == community).cloned();
    for logs in [logs.clone(), less.collect::<Vec<_>>()] {
        let s = HeadsStatement::sign(&old, last.community, server, 1, None, logs);
        let stated = Sync::Statement(Box::new(StatementDelta::new(&s, None)));
        let frame = Frame::new([vec![CH_SYNC], stated.encode()].concat()).unwrap();
        t.core("bob").handle(TransportEvent::Frame { from, frame });
    }
    assert_eq!(t.core("bob").store().statement_forks().len(), 1);
    t.steps_of(60);
    assert!(t.core("bob").node().last_statement().is_some());
}

/// While the owner has put the server out, its statements say nothing about
/// what happens then, but it signs them, and everybody keeps them. After a
/// restart it goes on from there, so once it is back, it is no liar.
#[test]
fn a_server_that_was_put_out_uses_no_number_twice() {
    let (mut t, server) = two_admins(4126);
    assert!(t.takes("owner", t.heads(), &ban(server)));
    t.steps_of(20);
    let said = t.c.host.node().last_statement().unwrap().clone();
    assert!(t.c.host.store().has_statement(&said.id()));
    t.c.restart_host().unwrap();
    t.owner_restores(server);
    t.settle();
    t.steps_of(100);
    let now = t.c.host.node().last_statement().unwrap().seq;
    assert!(now > said.seq, "{now} after {}", said.seq);
    for who in ["bob", "carl"] {
        let node = t.core(who).node();
        assert!(node.fork_proofs().is_empty(), "{who}");
        assert!(node.store().statement_forks().is_empty(), "{who}");
    }
}

/// The disk is full for a moment, and hosting ends with that error. What the
/// server had taken in by then isn't forgotten when it writes once more
/// before it ends. A statement that names it is on the disk then, and if the
/// entry weren't, the server would wait for it for good.
#[test]
fn a_full_disk_leaves_no_statement_without_its_entries() {
    let (mut t, _) = two_admins(4127);
    let (kind, body) = super::review::named("Olivia");
    let owner = t.id("owner");
    t.steps_of(20);
    let e = t.signed(&t.device_of("owner"), owner, t.heads(), 1, (kind, body));
    t.c.host.disk_is_full();
    t.c.host.take_in(e.bytes()).unwrap();
    assert!(t.c.host.drain().is_err());
    for _ in 0..30 {
        t.c.host.on_tick();
    }
    let last = t.c.host.node().last_statement().unwrap().clone();
    let c = last.community;
    assert_eq!(last.heads_of(&c), [e.id()], "it stated that");
    t.c.host.drain().unwrap();
    t.c.restart_host().unwrap();
    assert!(t.c.host.store().contains(&e.id()));
    assert!(!t.c.host.node().lost_something());
}

// -------------------------------------------- who is at a limit

/// The line for whoever runs the server says which device it was: a stolen
/// phone is no reason to remove its owner.
#[test]
fn whoever_is_at_the_limit_is_named_with_the_device() {
    let mut t = town(4111);
    t.c.host.time_is(1_000_000);
    let real = t.stencil("phone");
    let phone = t.device_of("phone");
    t.core("bob").set_profile("Bob", None).unwrap();
    t.settle();
    t.large(&phone, &real, 600, "phone");
    t.steps_of(400);
    let mut said = Vec::new();
    while let Some(e) = t.c.host.next_event() {
        if let crate::host::HostEvent::AtLimit {
            identity,
            name,
            device,
        } = e
        {
            said.push((identity, name, device));
        }
    }
    let bob = t.id("bob");
    assert_eq!(said, [(bob, Some("Bob".into()), phone.public())]);
}
