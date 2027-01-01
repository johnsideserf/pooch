//! `void` at the server's door and in the apps: the owner declares chosen
//! bans, removals and demotions void.

use pooch_wire::Hash;
use pooch_wire::body::Void;

use super::*;
use crate::moderation::BanWith;

fn void(entries: &[EntryId]) -> Body {
    let mut entries = entries.to_vec();
    entries.sort();
    Body::Void(Void { entries })
}

impl Town {
    /// `who` signs `body`, the server takes it, and it is this entry.
    fn enters(&mut self, who: &str, parents: Vec<EntryId>, body: &Body) -> EntryId {
        let e = self.signed(&self.device_of(who), self.id(who), parents, 1, what(body));
        self.c.host.take_in(e.bytes()).unwrap();
        e.id()
    }
}

/// Bob bans Carl as if from before Carl made his channel. Neither of them
/// can declare that void, and the owner can declare nothing else void. The
/// owner's word is taken, all apps come to the same community, and Carl is
/// back with his role and his channel, and writes there.
#[test]
fn the_door_takes_a_void_by_the_owner_and_nobody_else() {
    let (mut t, _) = two_admins(4150);
    let carl = t.id("carl");
    let before = t.heads();
    let plans = t.core("carl").create_channel("plans", false).unwrap();
    t.settle();
    let old = t.enters("bob", before, &ban(carl));
    assert_eq!(t.put_out("carl"), Ended::Banned);
    t.settle();
    let has = |t: &Town, who: &str| {
        let core = &t.c.nodes[who].core;
        core.store()
            .membership()
            .state()
            .channels
            .contains_key(&plans)
    };
    assert!(!has(&t, "owner") && !has(&t, "bob"));

    let heads = t.heads();
    let said = t.door_says("bob", heads.clone(), &void(&[old]));
    assert_eq!(said, Some(NotTaken::NeverCounted), "Bob isn't the owner");
    let said = t.door_says("owner", heads.clone(), &void(&[old, plans]));
    assert_eq!(said, Some(NotTaken::NeverCounted), "a channel stays");
    let said = t.door_says("owner", t.heads(), &void(&[Hash([7; 32])]));
    assert_eq!(said, Some(NotTaken::NeverCounted), "nobody knows that one");

    t.enters("owner", heads, &void(&[old]));
    t.settle();
    assert_eq!(t.role_of(&carl), Some(Role::Admin));
    for who in ["owner", "bob"] {
        assert!(has(&t, who), "{who}");
        let role = t.core(who).store().membership().state().role(&carl);
        assert_eq!(role, Some(Role::Admin), "{who}");
    }
    let link = t.c.invite(None).unwrap();
    t.c.rejoin("carl", &link).unwrap();
    t.settle();
    t.c.wait_can_post("carl", &plans, MAX).unwrap();
    t.say_in("carl", plans, "back again");
    for who in ["owner", "bob"] {
        let view = t.core(who).view(&plans).unwrap();
        let mut texts = view.messages.iter().map(|m| m.text.as_str());
        assert!(texts.any(|m| m == "back again"), "{who}");
    }
}

/// Bob's phone is stolen. The thief demotes Bob as if from before he banned
/// Carl, so that the ban doesn't count for now, and then removes the device
/// he did it with. The server doesn't take that: the ban would be void for
/// good. So the owner can bring it back.
#[test]
fn a_void_brings_back_what_a_thief_wanted_gone() {
    let (mut t, _) = two_admins(4153);
    let (bob, carl, good) = (t.id("bob"), t.id("carl"), t.key("bob"));
    let before = t.heads();
    t.core("bob").ban_member(carl, BanWith::default()).unwrap();
    t.put_out("carl");
    t.settle();
    let banned = t.heads();
    t.steps_of(pooch_sync::GRACE as u32 + 1);
    let down = t.enters("phone", before.clone(), &role(bob, Role::Member));
    assert_eq!(t.role_of(&bob), Some(Role::Member));
    assert_eq!(t.role_of(&carl), Some(Role::Admin), "the ban fell with it");
    let gone = Body::DeviceRemove(DeviceChange { device: good });
    let said = t.door_says("phone", vec![down], &gone);
    assert_eq!(said, Some(NotTaken::HasntSeen));

    t.enters("owner", t.heads(), &void(&[down]));
    assert_eq!(t.role_of(&bob), Some(Role::Admin));
    assert_eq!(t.role_of(&carl), None, "the ban is back");
    assert!(
        banned
            .iter()
            .all(|e| t.c.host.store().membership().is_effective(e))
    );
    // Bob puts the thief out as anybody does, although they do it again and
    // go on with more that doesn't count for now.
    t.enters("phone", before.clone(), &role(bob, Role::Mod));
    for n in 0..3 {
        t.enters(
            "phone",
            before.clone(),
            &role(carl, [Role::Member, Role::Mod][n % 2]),
        );
    }
    let phone = t.key("phone");
    t.remove("bob", phone);
    t.settle();
    let view = t.c.host.store().membership();
    assert!(!view.device_valid_at(&bob, &phone, &view.heads()));
    assert!(view.device_valid_at(&bob, &good, &view.heads()));
}

/// The owner puts the server out and takes that back. Whoever the server
/// had let in stays, and it lets in others as before.
#[test]
fn a_void_gets_the_server_back() {
    let (mut t, server) = two_admins(4151);
    let eve = t.eve_joins();
    let out = t.enters("owner", t.heads(), &ban(server));
    assert_eq!(t.role_of(&server), None);
    let said = t.door_says("bob", t.heads(), &void(&[out]));
    assert_eq!(said, Some(NotTaken::NeverCounted));
    t.enters("owner", t.heads(), &void(&[out]));
    assert_eq!(t.role_of(&server), Some(Role::Member));
    let dora = t.dora_joins();
    assert!(t.has_member(&eve) && t.has_member(&dora));
}

/// A device of the owner's that was removed signs a void as if from before.
/// It knew the ban then, so the server takes it, as it takes everything
/// that was right when it was signed, but it counts for nobody.
#[test]
fn a_void_by_a_device_that_was_removed_does_nothing() {
    let (mut t, _) = two_admins(4152);
    t.c.link_device("desk", "owner").unwrap();
    t.settle();
    let carl = t.id("carl");
    let out = t.enters("bob", t.heads(), &ban(carl));
    t.settle();
    let before = t.heads();
    let desk = t.key("desk");
    t.remove("owner", desk);
    t.settle();
    t.steps_of(pooch_sync::GRACE as u32 + 1);
    let owner = t.id("owner");
    let what = what(&void(&[out]));
    let e = t.signed(&t.device_of("desk"), owner, before, 9, what);
    t.c.host.take_in(e.bytes()).unwrap();
    let view = t.c.host.store().membership();
    assert!(view.is_effective(&out) && !view.is_effective(&e.id()));
    assert!(!t.has_member(&carl));
}
