//! Spike 10: deleting other people's messages, and what a removal does to
//! the messages of the person removed, through the entry store.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::*;
use pooch_auth::ContentReason;
use pooch_log::{EntryStatus, Invalid};
use pooch_wire::EntryId;
use pooch_wire::body::*;

/// The community of [`common::community`] (owner, admins alice and bob,
/// member carol) plus a moderator, a second member and carol's agent, in a
/// channel and in a DM with everyone in it.
struct Room {
    w: World,
    /// owner, admin, mod, member, agent, and the author of the messages.
    people: Vec<(&'static str, Person)>,
    author: Person,
    channel: EntryId,
    dm: EntryId,
    head: EntryId,
}

fn room() -> Room {
    let (mut w, owner, alice, _bob, carol, channel) = community();
    let dave = w.identity(40, &[channel]);
    let mut head = w.add(&owner, &dave, &[dave.id]);
    head = w.role(&owner, &dave, Role::Mod, &[head]);
    let erin = w.identity(41, &[head]);
    head = w.add(&owner, &erin, &[erin.id]);
    let bot = w.identity_with(42, Some(carol.id), &[head]);
    head = w.add(&owner, &bot, &[bot.id]);
    head = w.mem(
        &carol,
        Body::AgentCert(AgentCert {
            agent: bot.id,
            provider: "local".into(),
            memory: false,
            requested: AgentCaps::all(),
            ask: Scope::default(),
            command: Scope::default(),
            expires_at: None,
        }),
        &[head],
    );
    // The admins let the agent use DMs, so only the deletion rule is left
    // to stop it there.
    head = w.mem(
        &owner,
        Body::AgentCap(AgentCap {
            agent: bot.id,
            caps: AgentCaps::all(),
        }),
        &[head],
    );
    let everyone = vec![owner.id, alice.id, dave.id, carol.id, bot.id, erin.id];
    let dm = w.mem(&erin, Body::DmOpen(DmOpen { members: everyone }), &[head]);
    Room {
        w,
        people: vec![
            ("owner", owner),
            ("admin", alice),
            ("mod", dave),
            ("member", carol),
            ("agent", bot),
        ],
        author: erin,
        channel,
        dm,
        head: dm,
    }
}

#[test]
fn who_may_delete_other_peoples_messages_in_a_channel() {
    for (i, may) in [true, true, true, false, false].into_iter().enumerate() {
        let mut r = room();
        let (ch, head) = (r.channel, r.head);
        let m = r.w.say(&r.author, ch, "hi", &[], &[head]);
        let (name, who) = &r.people[i];
        let d = r.w.delete(who, ch, m, &[m], &[head]);
        let v = r.w.store.channel_view(&ch).unwrap();
        assert_eq!(v.messages[0].deleted, may, "{name}");
        if may {
            assert_eq!(r.w.status(&d), EntryStatus::Valid, "{name}");
            assert_eq!(v.messages[0].removed_by(), Some(who.id), "{name}");
        } else {
            assert_eq!(
                r.w.status(&d),
                EntryStatus::Invalid(Invalid::NotAuthor),
                "{name}"
            );
        }
    }
}

/// A server lets people in, but it has no rank. Whoever takes it over can't
/// delete what people wrote.
#[test]
fn a_server_cant_delete_other_peoples_messages() {
    let (mut w, owner, _alice, _bob, carol, ch) = community();
    let server = w.identity(90, &[ch]);
    let on = w.add(&owner, &server, &[server.id]);
    let servers = vec![server.id];
    let on = w.mem(&owner, Body::ServerList(ServerList { servers }), &[on]);
    let m = w.say(&carol, ch, "hi", &[], &[on]);
    let d = w.delete(&server, ch, m, &[m], &[on]);
    assert!(matches!(w.status(&d), EntryStatus::Invalid(_)));
    assert!(!w.store.channel_view(&ch).unwrap().messages[0].deleted);
}

#[test]
fn nobody_may_delete_other_peoples_messages_in_a_dm() {
    for i in 0..5 {
        let mut r = room();
        let (dm, head) = (r.dm, r.head);
        let m = r.w.say(&r.author, dm, "private", &[], &[head]);
        // A task thread in the DM is still the DM.
        let t = r.w.post(
            &r.author,
            dm,
            Body::ThreadOpen(ThreadOpen {
                root: m,
                title: "plan".into(),
            }),
            &[m],
            &[head],
        );
        let in_thread = r.w.say(&r.author, t, "also private", &[], &[head]);
        let (name, who) = &r.people[i];
        for (log, msg, parent) in [(dm, m, t), (t, in_thread, in_thread)] {
            let d = r.w.delete(who, log, msg, &[parent], &[head]);
            assert_eq!(
                r.w.status(&d),
                EntryStatus::Invalid(Invalid::NotAuthor),
                "{name}"
            );
            let v = r.w.store.channel_view(&log).unwrap();
            assert!(!v.messages[0].deleted, "{name}");
            assert!(!v.messages[0].text.is_empty(), "{name}");
        }
        // The author still can.
        let own = r.w.delete(&r.author, dm, m, &[t], &[head]);
        assert_eq!(r.w.status(&own), EntryStatus::Valid);
        let v = r.w.store.channel_view(&dm).unwrap();
        assert!(v.messages[0].deleted);
        assert_eq!(v.messages[0].removed_by(), None);
    }
}

#[test]
fn a_reader_can_tell_a_moderators_deletion_from_the_authors() {
    let mut r = room();
    let (ch, head) = (r.channel, r.head);
    let m1 = r.w.say(&r.author, ch, "one", &[], &[head]);
    let m2 = r.w.say(&r.author, ch, "two", &[m1], &[head]);
    let dave = &r.people[2].1;
    let d1 = r.w.delete(&r.author, ch, m1, &[m2], &[head]);
    // A moderator deleting it again later doesn't rewrite who did.
    let d2 = r.w.delete(dave, ch, m1, &[d1], &[head]);
    let d3 = r.w.delete(dave, ch, m2, &[d2], &[head]);
    r.w.delete(&r.author, ch, m2, &[d3], &[head]);
    let v = r.w.store.channel_view(&ch).unwrap();
    assert_eq!(v.messages[0].removed_by(), None);
    assert_eq!(v.messages[0].deletion.unwrap().id, d1);
    assert_eq!(v.messages[1].removed_by(), Some(dave.id));
    assert_eq!(v.messages[1].deletion.unwrap().id, d3);
}

#[test]
fn a_removed_person_cannot_post_but_what_they_said_stays() {
    let mut r = room();
    let (ch, head) = (r.channel, r.head);
    let before = r.w.say(&r.author, ch, "before", &[], &[head]);
    let dave = &r.people[2].1;
    let out = r.w.remove(dave, &r.author, &[head]);
    let after = r.w.say(&r.author, ch, "after", &[before], &[out]);
    assert_eq!(
        r.w.status(&after),
        EntryStatus::Invalid(Invalid::Content(ContentReason::NotAMember))
    );
    // The owner's statements show the community saw "before" first.
    let owner = &r.people[0].1;
    r.w.anchor(
        owner,
        (&[head], &[(ch, &[before])]),
        (&[out], &[(ch, &[before])]),
    );
    assert!(r.w.status(&before).is_accepted());
    // One backdated to before the removal, seen only after it, is not.
    let backdated = r.w.say(&r.author, ch, "sneaky", &[before], &[head]);
    r.w.statement(
        &r.people[0].1,
        &[(r.w.community, &[out]), (ch, &[backdated, after])],
    );
    assert!(matches!(
        r.w.status(&backdated),
        EntryStatus::Invalid(Invalid::SeenAfter(_))
    ));
}

#[test]
fn a_removed_owners_agent_cannot_post_either() {
    let mut r = room();
    let (ch, head) = (r.channel, r.head);
    let (dave, carol, bot) = (&r.people[2].1, &r.people[3].1, &r.people[4].1);
    let ok = r.w.say(bot, ch, "working", &[], &[head]);
    let out = r.w.remove(dave, carol, &[head]);
    let after = r.w.say(bot, ch, "still here", &[ok], &[out]);
    assert_eq!(
        r.w.status(&after),
        EntryStatus::Invalid(Invalid::Content(ContentReason::AgentOwnerNotMember))
    );
}
