//! `void` at the server's door and in the apps: the owner declares chosen
//! bans, removals and demotions void.

use pooch_wire::Hash;
use pooch_wire::body::Void;

use super::*;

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
    assert_eq!(t.role_of(&server), Some(Role::Admin));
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
