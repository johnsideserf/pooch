//! What the community's server may do by being on the server list, and what
//! nobody but the owner may do about it (protocol-outline §5.4, rules 11 and
//! 12). Whoever has taken a server over signs here as `server`.

use super::props::shuffled;
use super::same::{Dice, cases, first_case, history_with_server};
use super::servers::listing;
use super::*;

/// A community as the app founds it: the owner lets the server in and puts
/// it on the list before anybody else is there. Alice and Bob are admins,
/// Carol is a member.
struct Founded {
    log: Log,
    owner: Who,
    server: Who,
    alice: Who,
    bob: Who,
    carol: Who,
    /// The entry with the server list.
    listed: EntryId,
    head: EntryId,
}

fn founded() -> Founded {
    let (mut log, owner) = Log::new();
    let g = log.genesis();
    let server = log.identity(42, &[g]);
    let on = log.add(&owner, &server, &[server.id]);
    let listed = log.write(&owner, listing(&[&server]), &[on]);
    let alice = log.identity(10, &[listed]);
    let bob = log.identity(20, &[alice.id]);
    let carol = log.identity(30, &[bob.id]);
    let on = log.add(&server, &alice, &[carol.id]);
    let on = log.add(&server, &bob, &[on]);
    let on = log.add(&server, &carol, &[on]);
    let on = log.role(&owner, &alice, Role::Admin, &[on]);
    let head = log.role(&owner, &bob, Role::Admin, &[on]);
    Founded {
        log,
        owner,
        server,
        alice,
        bob,
        carol,
        listed,
        head,
    }
}

/// The state, after making sure that everybody has the same, whatever came
/// in first, all at once or one by one.
fn agreed(log: &Log) -> CommunityState {
    let all = log.view();
    let mut d = Dice::new(log.entries.len() as u64);
    for round in 0..12 {
        let prio: Vec<u32> = (0..32).map(|_| d.roll(1000) as u32).collect();
        let mixed = shuffled(&log.entries, &prio);
        let mut view = MembershipView::build(mixed[..1].to_vec()).expect("builds");
        for e in &mixed[1..] {
            view = view.with([e.clone()]).expect("builds");
        }
        for e in &log.entries {
            let id = e.id();
            assert_eq!(view.verdict(&id), all.verdict(&id), "round {round}");
        }
        assert_eq!(view.state(), all.state(), "round {round}");
    }
    all.state()
}

/// Everything that says whether somebody is in, and as what.
fn standing(target: IdentityId) -> Vec<Body> {
    let reason = None;
    let mut all = vec![
        Body::MemberAdd(MemberAdd { identity: target }),
        Body::MemberRemove(MemberRemove { target }),
        Body::Ban(Ban { target, reason }),
        Body::Unban(Unban { target }),
    ];
    for role in [Role::Member, Role::Mod, Role::Admin, Role::Owner] {
        all.push(Body::RoleSet(RoleSet { target, role }));
    }
    all
}

/// Founding needs no role for the server, and it lets people in.
#[test]
fn a_server_is_an_ordinary_member_and_lets_people_in() {
    let f = founded();
    let st = agreed(&f.log);
    assert_eq!(st.role(&f.server.id), Some(Role::Member));
    assert_eq!(st.role(&f.alice.id), Some(Role::Admin));
    assert_eq!(st.role(&f.carol.id), Some(Role::Member));
    let body = |who: &Who| Body::MemberAdd(MemberAdd { identity: who.id });
    let mut log = f.log;
    let dave = log.identity(40, &[f.head]);
    let view = log.view();
    let may = |who: &Who| {
        view.check_new(&who.id, &who.key.public(), &body(&dave))
            .is_ok()
    };
    assert!(may(&f.server) && may(&f.alice) && may(&f.owner));
    assert!(!may(&f.carol), "an ordinary member that isn't a server");
}

/// A server that the last list doesn't name lets nobody in, also while that
/// list isn't decided: it names Carol, who was a moderator. Whether she
/// still is hangs on Alice's word, and that on a ban of Alice that is looked
/// at later and falls, because the owner banned Bob.
#[test]
fn what_a_server_adds_waits_for_the_last_list() {
    let mut f = founded();
    let on = f.log.role(&f.owner, &f.carol, Role::Mod, &[f.head]);
    let down = f.log.role(&f.alice, &f.carol, Role::Member, &[on]);
    let list = f.log.write(&f.owner, listing(&[&f.carol]), &[down]);
    let dave = f.log.identity(40, &[list]);
    let add = f.log.add(&f.server, &dave, &[dave.id]);
    f.log.ban(&f.owner, &f.bob, &[on]);
    let mut late = on;
    for n in 0..8 {
        late = f.log.channel(&f.bob, &format!("c{n}"), &[late]);
    }
    let ban = f.log.ban(&f.bob, &f.alice, &[late]);
    assert_eq!(agreed(&f.log).servers, [f.carol.id]);
    let view = f.log.view();
    assert!(view.is_effective(&down) && view.is_effective(&list));
    assert!(!view.is_effective(&add) && !view.is_effective(&ban));
    assert!(!view.state().is_member(&dave.id));
}

/// Whatever needs a rank, now and as if from long ago.
#[test]
fn a_seized_server_cant_ban_promote_or_open_channels() {
    let mut f = founded();
    let channel = f.log.channel(&f.owner, "plans", &[f.head]);
    let closed = Body::ChannelMembers(ChannelMembers {
        channel,
        members: Some(vec![f.owner.id, f.alice.id]),
    });
    let closed = f.log.write(&f.owner, closed, &[channel]);
    let bot = f.log.identity_with(50, Some(f.carol.id), &[closed]);
    let on = f.log.add(&f.server, &bot, &[bot.id]);
    let dave = f.log.identity(40, &[on]);
    let on = f.log.ban(&f.alice, &dave, &[dave.id]);
    let before = agreed(&f.log);

    let mut tries = Vec::new();
    for who in [&f.owner, &f.alice, &f.carol, &dave, &f.server] {
        let all = standing(who.id);
        tries.extend(
            all.into_iter()
                .filter(|b| !matches!(b, Body::MemberAdd(_)) || who.id == dave.id),
        );
    }
    let (agent, on_) = (bot.id, true);
    tries.extend([
        Body::ChannelCreate(ChannelCreate {
            name: "mine".into(),
            topic: String::new(),
        }),
        Body::ChannelSet(ChannelSet {
            channel,
            name: Some("mine".into()),
            topic: None,
        }),
        Body::ChannelMembers(ChannelMembers {
            channel,
            members: None,
        }),
        listing(&[&f.server, &f.carol]),
        Body::AgentMute(AgentFlag { agent, on: on_ }),
        Body::AgentPause(AgentFlag { agent, on: on_ }),
        Body::AgentCap(AgentCap {
            agent,
            caps: AgentCaps::all(),
        }),
        Body::ProtocolLevel(ProtocolLevel { level: 2 }),
        Body::Void(Void { entries: vec![on] }),
    ]);
    for body in tries {
        for parents in [[on], [f.head], [f.listed]] {
            let e = f.log.write(&f.server, body.clone(), &parents);
            let view = f.log.view();
            assert!(!view.is_effective(&e), "{body:?}");
            assert_eq!(view.state(), before, "{body:?}");
            f.log.entries.pop();
        }
    }
}

/// Not with a moderator's rank, not with an admin's, and no app signs it.
#[test]
fn a_moderator_cant_ban_the_server() {
    let mut f = founded();
    let on = f.log.role(&f.owner, &f.carol, Role::Mod, &[f.head]);
    for who in [&f.carol, &f.alice, &f.server] {
        for body in standing(f.server.id) {
            let view = f.log.view();
            let new = view.check_new(&who.id, &who.key.public(), &body);
            assert!(new.is_err(), "{body:?}");
            let e = f.log.write(who, body.clone(), &[on]);
            let st = agreed(&f.log);
            assert!(!f.log.view().is_effective(&e), "{body:?}");
            assert_eq!(st.role(&f.server.id), Some(Role::Member), "{body:?}");
            f.log.entries.pop();
        }
    }
    // It goes on letting people in.
    let ban = f.log.ban(&f.carol, &f.server, &[on]);
    let dave = f.log.identity(40, &[ban]);
    f.log.add(&f.server, &dave, &[dave.id]);
    assert!(agreed(&f.log).is_member(&dave.id));
    // The owner can put it out. Then nobody but the owner lets it in again.
    let out = f.log.ban(&f.owner, &f.server, &[ban]);
    let eve = f.log.identity(41, &[out]);
    let late = f.log.add(&f.server, &eve, &[eve.id]);
    let back = f.log.unban(&f.alice, &f.server, &[late]);
    let st = agreed(&f.log);
    assert!(st.is_banned(&f.server.id) && !st.is_member(&eve.id));
    let back = f.log.unban(&f.owner, &f.server, &[back]);
    let again = f.log.add(&f.alice, &f.server, &[back]);
    assert!(!agreed(&f.log).is_member(&f.server.id));
    f.log.add(&f.owner, &f.server, &[again]);
    assert!(agreed(&f.log).is_member(&f.server.id));
}

/// Nor as if from any earlier moment, nor if somebody else is banned in the
/// same way first: whoever the server let in stays.
#[test]
fn an_old_dated_ban_of_the_server_by_an_admin_never_counts() {
    let mut f = founded();
    let dave = f.log.identity(40, &[f.head]);
    let on = f.log.add(&f.server, &dave, &[dave.id]);
    let on = f.log.role(&f.owner, &dave, Role::Admin, &[on]);
    for body in standing(f.server.id) {
        f.log.write(&f.alice, body, &[f.head]);
    }
    let st = agreed(&f.log);
    assert_eq!(st.role(&dave.id), Some(Role::Admin));
    assert_eq!(st.role(&f.server.id), Some(Role::Member));
    // In chains: Alice bans the server, Bob bans her, Dave bans him, each as
    // if the others weren't there, and the owner declares one void after the
    // other. Whatever counts and falls and counts again: the server is in.
    let one = f.log.ban(&f.alice, &f.server, &[f.head]);
    let two = f.log.ban(&f.bob, &f.alice, &[f.head]);
    let three = f.log.ban(&dave, &f.bob, &[on]);
    for (n, entries) in [vec![], vec![three], vec![two], vec![one]]
        .into_iter()
        .enumerate()
    {
        if !entries.is_empty() {
            let on = f.log.view().heads();
            f.log.write(&f.owner, Body::Void(Void { entries }), &on);
        }
        let st = agreed(&f.log);
        assert!(st.is_member(&dave.id), "{n}");
        assert_eq!(st.role(&f.server.id), Some(Role::Member), "{n}");
        assert!(!f.log.view().is_effective(&one), "{n}");
    }
}

/// The owner makes an ordinary member a second server. An admin who knew
/// them as that can date a ban back to before, and it is no use: the owner's
/// word is the higher one. What was there before the list stands.
#[test]
fn a_ban_of_somebody_who_becomes_a_server_meanwhile_falls() {
    for first in [true, false] {
        let mut f = founded();
        let list = listing(&[&f.server, &f.carol]);
        if first {
            f.log.ban(&f.alice, &f.carol, &[f.head]);
        }
        let on = f.log.write(&f.owner, list, &[f.head]);
        if !first {
            f.log.ban(&f.alice, &f.carol, &[f.head]);
        }
        let dave = f.log.identity(40, &[on]);
        f.log.add(&f.carol, &dave, &[dave.id]);
        let st = agreed(&f.log);
        assert_eq!(st.servers, [f.server.id, f.carol.id]);
        assert!(st.is_member(&f.carol.id) && st.is_member(&dave.id));
    }
    let mut f = founded();
    let ban = f.log.ban(&f.alice, &f.carol, &[f.head]);
    f.log
        .write(&f.owner, listing(&[&f.server, &f.carol]), &[ban]);
    let st = agreed(&f.log);
    assert!(st.is_banned(&f.carol.id));
    assert_eq!(st.servers, [f.server.id]);
}

/// Somebody who is being banned signs a ban of the server as if from before,
/// tied together with other things. It counts for nothing, and so nobody
/// waits for it: otherwise it would take down whom the server let in.
#[test]
fn a_ban_of_the_server_is_no_part_of_a_knot() {
    let mut f = founded();
    let dave = f.log.identity(40, &[f.head]);
    let on = f.log.add(&f.server, &dave, &[dave.id]);
    let on = f.log.role(&f.owner, &dave, Role::Admin, &[on]);
    // Dave, whom the server let in, bans Alice. She has seen nothing of it.
    let ban = f.log.ban(&dave, &f.alice, &[on]);
    let one = f.log.ban(&f.alice, &f.server, &[f.head]);
    f.log.ban(&f.alice, &dave, &[dave.id, one]);
    f.log.remove(&f.alice, &f.server, &[one]);
    let st = agreed(&f.log);
    assert!(f.log.view().is_effective(&ban));
    assert!(st.is_banned(&f.alice.id));
    assert_eq!(st.role(&dave.id), Some(Role::Admin));
}

/// A moderator can ban somebody as if from before they were let in. That
/// puts out an ordinary member, as it always could, but nobody above the
/// moderator: what the server signs isn't worth less for its having no rank.
#[test]
fn an_old_dated_ban_by_a_moderator_puts_out_no_admin() {
    let mut f = founded();
    let on = f.log.role(&f.owner, &f.carol, Role::Mod, &[f.head]);
    let dave = f.log.identity(40, &[on]);
    let eve = f.log.identity(41, &[dave.id]);
    let on = f.log.add(&f.server, &dave, &[eve.id]);
    let on = f.log.add(&f.server, &eve, &[on]);
    f.log.role(&f.owner, &dave, Role::Admin, &[on]);
    f.log.ban(&f.carol, &dave, &[eve.id]);
    f.log.ban(&f.carol, &eve, &[eve.id]);
    let st = agreed(&f.log);
    assert_eq!(st.role(&dave.id), Some(Role::Admin));
    assert!(st.is_banned(&eve.id));
}

/// Whoever bans, a server can't keep somebody in, nor let them in again
/// until the ban is lifted, however often it signs that and with what date.
/// A removal it can undo: that is how people come back with a link.
#[test]
fn a_ban_beats_the_servers_add() {
    let mut f = founded();
    let on = f.log.role(&f.owner, &f.carol, Role::Mod, &[f.head]);
    let dave = f.log.identity(40, &[on]);
    // At the same time, whichever comes in first.
    let add = f.log.add(&f.server, &dave, &[dave.id]);
    let ban = f.log.ban(&f.carol, &dave, &[dave.id]);
    assert!(agreed(&f.log).is_banned(&dave.id));
    // Again and again afterwards, and as if from before.
    let mut on = vec![add, ban];
    on.sort();
    for _ in 0..3 {
        let again = f.log.add(&f.server, &dave, &on);
        assert!(!f.log.view().is_effective(&again));
        f.log.add(&f.server, &dave, &[dave.id]);
        on = f.log.view().heads();
        assert!(agreed(&f.log).is_banned(&dave.id));
    }
    let lifted = f.log.unban(&f.carol, &dave, &on);
    assert!(!agreed(&f.log).is_member(&dave.id));
    let back = f.log.add(&f.server, &dave, &[lifted]);
    assert!(agreed(&f.log).is_member(&dave.id));
    let out = f.log.remove(&f.carol, &dave, &[back]);
    f.log.add(&f.server, &dave, &[back]);
    assert!(!agreed(&f.log).is_member(&dave.id), "as if from before");
    f.log.add(&f.server, &dave, &[out]);
    assert!(agreed(&f.log).is_member(&dave.id));
}

/// Nobody can be let in who is there already. But a server can sign it as if
/// from before, and letting in makes an ordinary member. Nobody loses a role
/// by that, whoever gave it.
#[test]
fn an_old_dated_add_by_the_server_takes_nobodys_role() {
    for role in [Role::Mod, Role::Admin] {
        let mut f = founded();
        let dave = f.log.identity(40, &[f.head]);
        let on = f.log.add(&f.server, &dave, &[dave.id]);
        f.log.role(&f.alice, &dave, role, &[on]);
        f.log.add(&f.server, &dave, &[dave.id]);
        assert_eq!(agreed(&f.log).role(&dave.id), Some(role));
    }
}

/// Somebody lifts a ban a second time without having heard of the first,
/// and the person came back in between, perhaps with a role since. Whoever
/// it is: lifting a ban puts nobody out.
#[test]
fn a_second_unban_puts_nobody_out_who_came_back() {
    for by in 0..3 {
        for role in [None, Some(Role::Mod), Some(Role::Admin)] {
            let mut f = founded();
            let on = f.log.role(&f.owner, &f.carol, Role::Mod, &[f.head]);
            let dave = f.log.identity(40, &[on]);
            let ban = f.log.ban(&f.carol, &dave, &[dave.id]);
            let lifted = f.log.unban(&f.alice, &dave, &[ban]);
            let back = f.log.add(&f.server, &dave, &[lifted]);
            if let Some(role) = role {
                f.log.role(&f.alice, &dave, role, &[back]);
            }
            let by = [&f.carol, &f.bob, &f.owner][by];
            f.log.unban(by, &dave, &[ban]);
            let st = agreed(&f.log);
            assert_eq!(st.role(&dave.id), role.or(Some(Role::Member)));
            // (Of a role by an admin and a moderator's second unban only the
            // role counts. There is nothing left to lift.)
            for e in [lifted, back] {
                assert_eq!(f.log.view().verdict(&e), Some(Verdict::Valid));
            }
        }
    }
}

/// A server signs that it lets somebody in, as if from before they were
/// banned. Whoever lifted the ban hasn't seen that, but it is no return: it
/// hasn't seen the ban. Otherwise a role from the time of the ban would be
/// theirs, and nobody had let them in.
#[test]
fn an_old_dated_add_by_the_server_is_no_return() {
    let mut f = founded();
    let dave = f.log.identity(40, &[f.head]);
    let on = f.log.add(&f.server, &dave, &[dave.id]);
    let ban = f.log.ban(&f.alice, &dave, &[on]);
    f.log.role(&f.bob, &dave, Role::Mod, &[on]);
    f.log.unban(&f.alice, &dave, &[ban]);
    assert!(!agreed(&f.log).is_member(&dave.id));
    f.log.add(&f.server, &dave, &[dave.id]);
    assert_eq!(agreed(&f.log).role(&dave.id), None);
}

/// Nobody has to be dishonest for it. Dave is back and an admin. Alice
/// hasn't heard of that, bans him again and lifts it again. He came back
/// after the first ban and not after the second.
#[test]
fn a_return_counts_after_every_ban_that_was_lifted() {
    let mut f = founded();
    let dave = f.log.identity(40, &[f.head]);
    let first = f.log.ban(&f.alice, &dave, &[dave.id]);
    let lifted = f.log.unban(&f.alice, &dave, &[first]);
    let back = f.log.add(&f.server, &dave, &[lifted]);
    f.log.role(&f.bob, &dave, Role::Admin, &[back]);
    let second = f.log.ban(&f.alice, &dave, &[lifted]);
    f.log.unban(&f.alice, &dave, &[second]);
    assert_eq!(agreed(&f.log).role(&dave.id), None);
    // The next time they come back is after both.
    let all = f.log.view().heads();
    f.log.add(&f.server, &dave, &all);
    assert_eq!(agreed(&f.log).role(&dave.id), Some(Role::Member));
}

/// The same with a removal that whoever lifted the ban had seen. Dave was
/// banned and removed at the same time, and came back after the ban alone.
/// The removal beats that, and a second unban doesn't change it.
#[test]
fn a_return_counts_after_every_removal_too() {
    let mut f = founded();
    let dave = f.log.identity(40, &[f.head]);
    let on = f.log.add(&f.server, &dave, &[dave.id]);
    let ban = f.log.ban(&f.alice, &dave, &[on]);
    let gone = f.log.remove(&f.bob, &dave, &[on]);
    let lifted = f.log.unban(&f.alice, &dave, &[ban]);
    f.log.add(&f.server, &dave, &[lifted]);
    assert_eq!(agreed(&f.log).role(&dave.id), None);
    f.log.unban(&f.bob, &dave, &[ban, gone]);
    assert_eq!(agreed(&f.log).role(&dave.id), None);
}

/// What one entry of Dave's has seen is the start for the next one in the
/// same line: what came since still counts, for him and against him.
#[test]
fn a_line_of_entries_hears_of_every_return_and_every_ban() {
    let profile = || {
        Body::ProfileSet(ProfileSet {
            name: "Dave".into(),
            avatar: None,
        })
    };
    let says = |f: &mut Founded, dave: &Who, on: &[EntryId]| {
        let id = f.log.write(dave, profile(), on);
        agreed(&f.log);
        f.log.view().verdict(&id)
    };
    let out = Some(Verdict::Invalid(Reason::AuthorNotMember));

    // He is back, and then banned and forgiven once more. A role from beside
    // the second ban doesn't let him in.
    let mut f = founded();
    let dave = f.log.identity(40, &[f.head]);
    let ban = f.log.ban(&f.alice, &dave, &[dave.id]);
    let lifted = f.log.unban(&f.alice, &dave, &[ban]);
    let back = f.log.add(&f.server, &dave, &[lifted]);
    let other = f.log.unban(&f.bob, &dave, &[ban]);
    assert_eq!(says(&mut f, &dave, &[back, other]), Some(Verdict::Valid));
    let first = f.log.view().heads();
    let role = f.log.role(&f.bob, &dave, Role::Mod, &[back]);
    let second = f.log.ban(&f.alice, &dave, &[back]);
    let again = f.log.unban(&f.alice, &dave, &[second]);
    let on = [first, vec![role, again]].concat();
    assert_eq!(says(&mut f, &dave, &on), out);

    // What lets him in is no return at first, and then there is one.
    let mut f = founded();
    let dave = f.log.identity(40, &[f.head]);
    let ban = f.log.ban(&f.alice, &dave, &[dave.id]);
    let lifted = f.log.unban(&f.alice, &dave, &[ban]);
    let other = f.log.unban(&f.bob, &dave, &[ban]);
    let old = f.log.add(&f.server, &dave, &[dave.id]);
    assert_eq!(says(&mut f, &dave, &[old, other]), out);
    let first = f.log.view().heads();
    let back = f.log.add(&f.server, &dave, &[lifted]);
    let on = [first, vec![back]].concat();
    assert_eq!(says(&mut f, &dave, &on), Some(Verdict::Valid));
}

/// Whether a list can become void later: if an admin let somebody on it in,
/// or said anything else about them that the list has seen. Not for the
/// server that asks: it takes nobody else's word about itself, and if it was
/// let in by an admin before it was a server, no list could ever name it.
#[test]
fn a_list_can_fall_if_an_admin_had_a_say() {
    let mut f = founded();
    let [by_server, by_owner, by_admin, back] =
        [40, 41, 42, 43].map(|n| f.log.identity(n, &[f.head]));
    let mut on = f.log.add(&f.server, &by_server, &[by_server.id]);
    on = f.log.add(&f.owner, &by_owner, &[on, by_owner.id]);
    on = f.log.add(&f.bob, &by_admin, &[on, by_admin.id]);
    on = f.log.add(&f.server, &back, &[on, back.id]);
    let seen = on;
    on = f.log.ban(&f.bob, &back, &[on]);
    on = f.log.unban(&f.owner, &back, &[on]);
    on = f.log.add(&f.server, &back, &[on]);
    let mut can_fall = |who: &[&Who], on, me: Option<&Who>| {
        let mut servers: Vec<IdentityId> = who.iter().map(|w| w.id).collect();
        servers.push(f.server.id);
        servers.sort();
        let id = f
            .log
            .write(&f.owner, Body::ServerList(ServerList { servers }), &[on]);
        let view = f.log.view();
        let e = view.entries().iter().find(|e| e.id() == id).unwrap();
        view.list_can_fall(e, me.map(|w| &w.id))
    };
    assert!(!can_fall(&[], on, None));
    assert!(!can_fall(&[&by_server, &by_owner], on, None));
    assert!(can_fall(&[&by_server, &by_admin], on, None));
    assert!(can_fall(&[&back], on, None));
    assert!(!can_fall(&[&back], seen, None), "it hasn't seen the ban");
    assert!(!can_fall(&[&by_admin], on, Some(&by_admin)));
    assert!(can_fall(&[&by_admin, &back], on, Some(&by_admin)));
}

/// What the outline says about an old word that arrives late. Alice meant
/// the first ban, and hadn't heard that Dave was back and banned again. An
/// admin's word voids a moderator's all the same, and whoever means the ban
/// signs it again.
#[test]
fn a_late_unban_voids_a_newer_ban_by_somebody_below() {
    let mut f = founded();
    let on = f.log.role(&f.owner, &f.carol, Role::Mod, &[f.head]);
    let dave = f.log.identity(40, &[on]);
    let ban = f.log.ban(&f.carol, &dave, &[dave.id]);
    let lifted = f.log.unban(&f.bob, &dave, &[ban]);
    let back = f.log.add(&f.server, &dave, &[lifted]);
    let again = f.log.ban(&f.carol, &dave, &[back]);
    f.log.unban(&f.alice, &dave, &[ban]);
    assert_eq!(agreed(&f.log).role(&dave.id), Some(Role::Member));
    assert!(!f.log.view().is_effective(&again));
    let all = f.log.view().heads();
    f.log.ban(&f.carol, &dave, &all);
    assert!(agreed(&f.log).is_banned(&dave.id));
}

/// Lifting a ban lets nobody in, and still beats another ban by somebody
/// below (spike 10).
#[test]
fn an_unban_lets_nobody_in() {
    let mut f = founded();
    let ban = f.log.ban(&f.alice, &f.carol, &[f.head]);
    let other = f.log.ban(&f.bob, &f.carol, &[f.head]);
    f.log.unban(&f.owner, &f.carol, &[ban]);
    let st = agreed(&f.log);
    assert!(!f.log.view().is_effective(&other));
    assert!(!st.is_banned(&f.carol.id) && !st.is_member(&f.carol.id));

    // Nor if somebody gave them a role at the same time as the ban, or if
    // another ban of theirs waits for the owner.
    let mut f = founded();
    let ban = f.log.ban(&f.alice, &f.carol, &[f.head]);
    f.log.role(&f.bob, &f.carol, Role::Mod, &[f.head]);
    assert!(agreed(&f.log).is_banned(&f.carol.id));
    f.log.unban(&f.alice, &f.carol, &[ban]);
    let st = agreed(&f.log);
    assert!(!st.is_banned(&f.carol.id) && !st.is_member(&f.carol.id));

    // Whoever came back, and was put out and forgiven again, is out.
    let mut f = founded();
    let ban = f.log.ban(&f.alice, &f.carol, &[f.head]);
    let on = f.log.unban(&f.alice, &f.carol, &[ban]);
    let on = f.log.add(&f.server, &f.carol, &[on]);
    let on = f.log.ban(&f.alice, &f.carol, &[on]);
    f.log.unban(&f.alice, &f.carol, &[on]);
    f.log.unban(&f.bob, &f.carol, &[ban]);
    assert!(!agreed(&f.log).is_member(&f.carol.id));
}

/// A server signs that it lets somebody in, as if from before they were in
/// for the first time. They had been banned since, and that was lifted.
#[test]
fn an_old_dated_add_by_the_server_bans_nobody_again() {
    let mut f = founded();
    let on = f.log.role(&f.owner, &f.carol, Role::Mod, &[f.head]);
    let dave = f.log.identity(40, &[on]);
    let on = f.log.add(&f.server, &dave, &[dave.id]);
    let on = f.log.ban(&f.carol, &dave, &[on]);
    let lifted = f.log.unban(&f.carol, &dave, &[on]);
    let on = f.log.add(&f.server, &dave, &[lifted]);
    f.log.role(&f.owner, &dave, Role::Admin, &[on]);
    f.log.add(&f.server, &dave, &[dave.id]);
    assert!(f.log.view().is_effective(&lifted));
    assert_eq!(agreed(&f.log).role(&dave.id), Some(Role::Admin));
}

/// Dave and Eve, moderators, want to be rid of a moderator's ban. They tie
/// it into a circle with somebody's word that a moderator's ban might have
/// to wait for: a server lets Dave in again, or an admin puts him out as
/// well.
#[test]
fn nobody_helps_two_moderators_out_of_a_ban() {
    for helper in 0..4 {
        let mut f = founded();
        let dave = f.log.identity(40, &[f.head]);
        let eve = f.log.identity(41, &[dave.id]);
        let mut on = f.log.role(&f.owner, &f.carol, Role::Mod, &[eve.id]);
        for who in [&dave, &eve] {
            on = f.log.add(&f.server, who, &[on]);
            on = f.log.role(&f.owner, who, Role::Mod, &[on]);
        }
        let ban = f.log.ban(&f.carol, &dave, &[on]);
        let one = f.log.ban(&dave, &eve, &[on]);
        let two = f.log.ban(&eve, &dave, &[one]);
        assert!(agreed(&f.log).is_banned(&dave.id), "without help");
        match helper {
            0 => f.log.add(&f.server, &dave, &[two]),
            1 => f.log.add(&f.bob, &dave, &[two]),
            2 => f.log.remove(&f.bob, &dave, &[two]),
            _ => f.log.ban(&f.bob, &dave, &[two]),
        };
        let st = agreed(&f.log);
        assert!(f.log.view().is_effective(&ban), "{helper}");
        assert!(st.is_banned(&dave.id), "{helper}");
    }
}

/// Whoever is taken off the list is a person like any other again.
#[test]
fn whoever_is_taken_off_the_list_is_a_person_again() {
    let mut f = founded();
    let both = listing(&[&f.server, &f.carol]);
    let on = f.log.write(&f.owner, both.clone(), &[f.head]);
    let off = f.log.write(&f.owner, listing(&[&f.server]), &[on]);
    let role = f.log.role(&f.owner, &f.carol, Role::Mod, &[off]);
    assert_eq!(agreed(&f.log).role(&f.carol.id), Some(Role::Mod));
    let ban = Body::Ban(Ban {
        target: f.carol.id,
        reason: None,
    });
    let may = |f: &Founded| {
        let (who, view) = (&f.alice, f.log.view());
        view.check_new(&who.id, &who.key.public(), &ban)
    };
    assert_eq!(may(&f), Ok(()));
    let out = f.log.write(&f.alice, ban.clone(), &[role]);
    assert!(agreed(&f.log).is_banned(&f.carol.id));
    f.log.entries.pop();
    // Not if they haven't seen that she is off, and not once she is on again.
    let blind = f.log.write(&f.alice, ban.clone(), &[on]);
    assert_eq!(invalid(f.log.view().verdict(&blind)), Reason::OnlyTheOwner);
    f.log
        .write(&f.owner, role_to(&f.carol, Role::Member), &[role]);
    let heads = f.log.view().heads();
    let again = f.log.write(&f.owner, both, &heads);
    assert_eq!(may(&f), Err(Reason::OnlyTheOwner));
    let late = f.log.write(&f.alice, ban, &[again]);
    assert_eq!(invalid(f.log.view().verdict(&late)), Reason::OnlyTheOwner);
    assert!(agreed(&f.log).is_member(&f.carol.id));
    assert_ne!(out, late);
}

fn role_to(who: &Who, role: Role) -> Body {
    Body::RoleSet(RoleSet {
        target: who.id,
        role,
    })
}

/// Only a list that came after the one with them ends it: not one from the
/// same time, by the owner's other device say, and not one by a device that
/// had been removed.
#[test]
fn a_list_from_the_same_time_ends_no_protection() {
    let mut f = founded();
    let phone = key(60);
    let add = Body::DeviceAdd(DeviceChange {
        device: phone.public(),
    });
    let at = f.log.write(&f.owner, add, &[f.head]);
    let with = f
        .log
        .write(&f.owner, listing(&[&f.server, &f.carol]), &[at]);
    let bare = listing(&[&f.server]);
    let beside = f.log.write_ts(&phone, f.owner.id, bare.clone(), &[at], 0);
    let mut on = vec![with, beside];
    on.sort();
    let ban = f.log.ban(&f.alice, &f.carol, &on);
    assert_eq!(invalid(f.log.view().verdict(&ban)), Reason::OnlyTheOwner);
    agreed(&f.log);
    f.log.entries.pop();

    // After it, but the device is removed by somebody who hadn't seen that.
    let after = f.log.write_ts(&phone, f.owner.id, bare, &on, 0);
    let ban = f.log.ban(&f.alice, &f.carol, &[after]);
    assert!(agreed(&f.log).is_banned(&f.carol.id));
    let gone = Body::DeviceRemove(DeviceChange {
        device: phone.public(),
    });
    f.log.write(&f.owner, gone, &[with]);
    assert!(agreed(&f.log).is_member(&f.carol.id));
    assert_eq!(invalid(f.log.view().verdict(&ban)), Reason::OnlyTheOwner);
}

/// Not by an admin, not by the owner by accident, and not by putting an
/// admin on the list.
#[test]
fn nobody_gives_a_server_a_rank() {
    let mut f = founded();
    let mut on = f.head;
    for role in [Role::Mod, Role::Admin] {
        let body = Body::RoleSet(RoleSet {
            target: f.server.id,
            role,
        });
        let view = f.log.view();
        let by = &f.owner;
        assert!(view.check_new(&by.id, &by.key.public(), &body).is_err());
        on = f.log.write(&f.owner, body.clone(), &[on]);
        assert!(!f.log.view().is_effective(&on));
        // At the same time as the list, by another device of the owner's.
        f.log.write(&f.owner, body, &[f.server.id]);
    }
    assert_eq!(agreed(&f.log).role(&f.server.id), Some(Role::Member));
    for who in [&f.alice, &f.owner] {
        let list = f.log.write(&f.owner, listing(&[&f.server, who]), &[on]);
        assert!(!f.log.view().is_effective(&list));
    }
    assert_eq!(agreed(&f.log).servers, [f.server.id]);
}

/// Whoever isn't on the list any more lets nobody in, and is a member like
/// any other: an admin who knows that can put them out.
#[test]
fn a_server_lets_people_in_while_it_is_on_the_list() {
    let mut f = founded();
    let on = f.log.write(&f.owner, listing(&[&f.carol]), &[f.head]);
    let dave = f.log.identity(40, &[on]);
    let eve = f.log.identity(41, &[dave.id]);
    let old = f.log.add(&f.server, &dave, &[eve.id]);
    let new = f.log.add(&f.carol, &eve, &[old]);
    let st = agreed(&f.log);
    assert!(!st.is_member(&dave.id) && st.is_member(&eve.id));
    f.log.ban(&f.alice, &f.server, &[f.head]);
    assert!(agreed(&f.log).is_member(&f.server.id), "she didn't know");
    f.log.ban(&f.alice, &f.server, &[new]);
    let st = agreed(&f.log);
    assert!(st.is_banned(&f.server.id) && st.is_member(&f.bob.id));
}

/// A list that makes a ban fall is the owner cancelling it, and is shown as
/// that, in both places. What never counted, because its signer knew about
/// the list, has no line.
#[test]
fn a_ban_that_a_list_cancels_has_a_line() {
    let mut f = founded();
    let dave = f.log.identity(40, &[f.head]);
    let on = f.log.add(&f.server, &dave, &[dave.id]);
    let ban = f.log.ban(&f.alice, &f.carol, &[on]);
    let other = f.log.ban(&f.bob, &dave, &[on]);
    // (Nor has what nobody without a rank can do.)
    f.log.ban(&dave, &f.carol, &[on]);
    let list = f
        .log
        .write(&f.owner, listing(&[&f.server, &f.carol]), &[on]);
    let late = f.log.ban(&f.alice, &f.carol, &[list]);
    let second = f.log.write(&f.owner, listing(&[&f.carol]), &[on]);
    agreed(&f.log);
    let view = f.log.view();
    assert!(view.state().is_member(&f.carol.id) && view.is_effective(&other));
    let by = f.alice.id;
    let word = ModAction::DeclaredVoid {
        entry: ban,
        by,
        was: Undone::Ban,
    };
    let about = |e: &&ModEvent| e.target == f.carol.id;
    let log: Vec<_> = view.moderation_events();
    let log: Vec<_> = log.iter().filter(about).collect();
    let said: Vec<_> = log.iter().map(|e| (e.id, e.action, e.void)).collect();
    let one = list.min(second);
    assert!(said.contains(&(ban, ModAction::Banned, true)), "{said:?}");
    assert!(said.contains(&(one, word, false)), "{said:?}");
    assert_eq!(
        said.len(),
        2,
        "once each, and nothing about {late}: {said:?}"
    );

    let lines = view.people_events();
    let about = lines.iter().filter(|e| e.who == f.carol.id);
    let banned = about.clone().find(|e| e.id == ban).expect("the ban");
    assert!(banned.void && banned.what == Happening::Banned);
    let word = about.clone().find(|e| e.id == one).expect("the list");
    assert!(matches!(word.what, Happening::DeclaredVoid { entry, .. } if entry == ban));
    assert!(!about.clone().any(|e| e.id == late));
}

/// Taking a seized server off the list isn't enough: it can still let people
/// in as if that had been before. A ban by the owner ends it, also for what
/// it signs later with an old date. Whom it let in before the ban stays.
#[test]
fn a_seized_server_has_to_be_banned_not_only_replaced() {
    let mut f = founded();
    let off = f.log.write(&f.owner, listing(&[&f.carol]), &[f.head]);
    let dave = f.log.identity(40, &[f.head]);
    f.log.add(&f.server, &dave, &[dave.id]);
    assert!(agreed(&f.log).is_member(&dave.id));
    let seen = {
        let mut on = vec![off, dave.id];
        on.extend(f.log.view().heads());
        on.sort();
        on.dedup();
        on
    };
    f.log.ban(&f.owner, &f.server, &seen);
    let eve = f.log.identity(41, &[f.head]);
    let late = f.log.add(&f.server, &eve, &[eve.id]);
    let st = agreed(&f.log);
    assert!(!f.log.view().is_effective(&late) && !st.is_member(&eve.id));
    assert!(st.is_member(&dave.id) && st.is_member(&f.alice.id));
}

/// Its devices are its own, like anybody's: no other person's key adds or
/// takes away one, the owner's neither.
#[test]
fn nobody_else_changes_a_servers_devices() {
    let mut f = founded();
    let other = key(99).public();
    for who in [&f.owner, &f.alice, &f.carol] {
        for device in [other, f.server.key.public()] {
            let change = DeviceChange { device };
            for body in [Body::DeviceAdd(change.clone()), Body::DeviceRemove(change)] {
                f.log
                    .write_ts(&who.key, f.server.id, body.clone(), &[f.head], 0);
                f.log.write(who, body, &[f.head]);
            }
        }
    }
    agreed(&f.log);
    let view = f.log.view();
    let of = |k| view.device_valid_at(&f.server.id, &k, &view.heads());
    assert!(of(f.server.key.public()) && !of(other));
}

/// A list that a stolen device of the owner's signed as if from before it was
/// removed counts for nothing, and so does what it says about whom only the
/// owner decides. Whatever comes in first: the ban, the list or the removal.
#[test]
fn a_list_by_a_removed_device_protects_nobody() {
    let mut f = founded();
    let phone = key(60);
    let device = phone.public();
    let add = Body::DeviceAdd(DeviceChange { device });
    let has = f.log.write(&f.owner, add, &[f.head]);
    let ban = f.log.ban(&f.alice, &f.carol, &[has]);
    let list = listing(&[&f.server, &f.carol]);
    let list = f.log.write_ts(&phone, f.owner.id, list, &[has], 0);
    let st = agreed(&f.log);
    assert!(st.is_member(&f.carol.id) && !f.log.view().is_effective(&ban));
    let gone = Body::DeviceRemove(DeviceChange { device });
    f.log.write(&f.owner, gone, &[has]);
    let st = agreed(&f.log);
    assert!(!f.log.view().is_effective(&list));
    assert_eq!(st.servers, [f.server.id]);
    assert!(st.is_banned(&f.carol.id));
}

/// A ban that the owner declares void, and on another device they make the
/// banned one a server at the same time. It counts for nothing either way,
/// but everybody has to give the same reason, whatever came in first.
#[test]
fn a_ban_that_is_void_twice_has_one_reason() {
    let mut f = founded();
    let ban = f.log.ban(&f.alice, &f.carol, &[f.head]);
    let void = Body::Void(Void { entries: vec![ban] });
    f.log.write(&f.owner, void, &[ban]);
    agreed(&f.log);
    f.log
        .write(&f.owner, listing(&[&f.server, &f.carol]), &[f.head]);
    agreed(&f.log);
    let why = invalid(f.log.view().verdict(&ban));
    assert_eq!(why, Reason::OnlyTheOwner);
}

/// Whatever a server signs to let people in, about anybody and on top of
/// anything, changes nothing for anybody else until somebody builds on it:
/// each verdict stays as it was, and whoever is a member or banned stays
/// what they are.
#[test]
fn what_a_server_adds_changes_no_word_of_anybody_elses() {
    let (mut counted, mut was_something) = (0, 0);
    for seed in first_case()..first_case() + cases() {
        let (mut log, server) = history_with_server(seed, seed % 2 == 0);
        let before = log.view();
        let was = before.state();
        let mut d = Dice::new(seed + 3);
        let own = key(42);
        let at: Vec<EntryId> = log.entries.iter().map(|e| e.id()).collect();
        let genesis = |e: &&SignedEntry| e.entry().kind == Kind::IDENTITY_GENESIS;
        let people: Vec<IdentityId> = log.entries.iter().filter(genesis).map(|e| e.id()).collect();
        let mut signed = Vec::new();
        for _ in 0..4 {
            // Where they weren't in, if they ever weren't: there it counts.
            let (mut identity, mut on) = (people[0], at[0]);
            for _ in 0..12 {
                identity = people[d.roll(people.len())];
                on = match d.roll(3) {
                    0 => identity,
                    _ => at[d.roll(at.len())],
                };
                let then = before.state_at(&[on]);
                if then.servers.contains(&server) && !then.members.contains_key(&identity) {
                    break;
                }
            }
            let mut on = vec![on];
            on.extend(signed.last().filter(|_| d.roll(3) == 0));
            on.sort();
            on.dedup();
            let body = Body::MemberAdd(MemberAdd { identity });
            signed.push(log.write_ts(&own, server, body, &on, 0));
            was_something += usize::from(was.members.contains_key(&identity));
        }
        let after = log.view();
        counted += signed.iter().filter(|e| after.is_effective(e)).count();
        for id in &at {
            let kind = log.entries[before.graph().idx(id).expect("there")]
                .entry()
                .kind;
            let what = format!("history {seed}: {kind:?}");
            assert_eq!(before.verdict(id), after.verdict(id), "{what}");
        }
        let now = after.state();
        for (who, status) in &was.members {
            assert_eq!(now.members.get(who), Some(status), "history {seed}");
        }
        assert_eq!((was.channels, was.servers), (now.channels, now.servers));
    }
    assert!(
        counted > 500 && was_something > 500,
        "{counted}, {was_something}"
    );
}

/// What the rules promise, in random histories in which everybody signs
/// anything, the server's key included.
#[test]
fn a_dishonest_server_gets_nothing_else_in_random_histories() {
    let (mut let_in, mut refused, mut about, mut put_out) = (0, 0, 0, 0);
    for seed in first_case()..first_case() + cases() {
        let (log, server) = history_with_server(seed, seed % 2 == 0);
        let view = log.view();
        let owner = view.owner();
        let now = view.state();
        // Every list that a device of the owner's signed, counting or not.
        let lists: Vec<(usize, Vec<IdentityId>)> = log
            .entries
            .iter()
            .filter(|e| e.author_identity() == owner)
            .filter(|e| {
                let why = view.verdict(&e.id());
                !matches!(
                    why,
                    Some(Verdict::Invalid(
                        Reason::DeviceNotValid
                            | Reason::DeviceRevokedConcurrently
                            | Reason::Overruled
                    ))
                )
            })
            .filter_map(|e| match Body::decode(e.entry().kind, &e.entry().body) {
                Ok(Body::ServerList(b)) => Some((view.graph().idx(&e.id())?, b.servers)),
                _ => None,
            })
            .collect();
        // Whether `who` is a server to the entry at `n`, or to one that
        // comes now.
        let before = |a: usize, b: usize| view.graph().before(a, b);
        let server_to = |who: &IdentityId, n: Option<usize>| {
            lists.iter().any(|(l, with)| {
                with.contains(who)
                    && n.is_none_or(|n| !before(n, *l))
                    && !lists.iter().any(|(m, without)| {
                        !without.contains(who) && before(*l, *m) && n.is_none_or(|n| before(*m, n))
                    })
            })
        };
        // A server never has a rank, as long as it is one.
        for s in view.ever_servers().iter().filter(|s| server_to(s, None)) {
            assert_eq!(now.role(s).unwrap_or(Role::Member), Role::Member);
        }
        for e in &log.entries {
            let (id, kind) = (e.id(), e.entry().kind);
            let counts = view.is_effective(&id);
            let by = e.author_identity();
            let n = view.graph().idx(&id).expect("there");
            if by == server && kind.info().is_some() {
                let may = [
                    Kind::IDENTITY_GENESIS,
                    Kind::MEMBER_ADD,
                    Kind::PROFILE_SET,
                    Kind::DM_OPEN,
                    Kind::DEVICE_ADD,
                    Kind::DEVICE_REMOVE,
                    Kind::IDENTITY_RECOVER,
                ];
                // (To whatever has seen a later list without it, it is a
                // person like any other, and can be given a role. That goes
                // also for a list that is void because it names somebody
                // with a rank: nobody waits to find out. No app signs one,
                // and no honest server takes it.)
                let may = may.contains(&kind) || !server_to(&server, Some(n));
                assert!(may || !counts, "history {seed}: {kind:?}");
                let_in += usize::from(counts && kind == Kind::MEMBER_ADD);
                refused += usize::from(!may);
            }
            let Ok(body) = Body::decode(kind, &e.entry().body) else {
                continue;
            };
            let target = match &body {
                Body::MemberAdd(b) => b.identity,
                Body::MemberRemove(b) => b.target,
                Body::Ban(b) => b.target,
                Body::Unban(b) => b.target,
                Body::RoleSet(b) => b.target,
                _ => continue,
            };
            // Whoever is put out is out, unless something later undid that,
            // whatever the server signed at the same time or as if before.
            if matches!(body, Body::Ban(_) | Body::MemberRemove(_))
                && view.verdict(&id) == Some(Verdict::Valid)
            {
                let undone = log.entries.iter().any(|l| {
                    let m = view.graph().idx(&l.id()).expect("there");
                    let back = match Body::decode(l.entry().kind, &l.entry().body) {
                        Ok(Body::MemberAdd(b)) => b.identity == target,
                        Ok(Body::Unban(b)) => b.target == target,
                        _ => false,
                    };
                    back && view.is_effective(&l.id()) && view.graph().before(n, m)
                });
                put_out += usize::from(!undone);
                assert!(
                    undone || !now.is_member(&target),
                    "history {seed}: {body:?}"
                );
            }
            if server_to(&target, Some(n)) && by != owner {
                about += 1;
                assert!(!counts, "history {seed}: {body:?}");
            }
        }
    }
    for (what, n) in [
        ("let in", let_in),
        ("refused", refused),
        ("about", about),
        ("put out", put_out),
    ] {
        assert!(n > 200, "{what}: {n}");
    }
}
