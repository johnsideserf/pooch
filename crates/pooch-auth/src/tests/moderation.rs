//! Spike 10: who may remove, ban, unban and change roles, and how
//! concurrent moderation merges.

use super::*;

/// Two of each rank, so "someone of the same rank" and "yourself" are
/// different cases. The agent runs for `member`.
struct Cast {
    log: Log,
    people: Vec<(&'static str, Who)>,
    head: EntryId,
}

fn cast() -> Cast {
    let (mut log, owner) = Log::new();
    let mut head = log.genesis();
    let mut people = Vec::new();
    for (i, (name, role)) in [
        ("admin", Role::Admin),
        ("admin2", Role::Admin),
        ("mod", Role::Mod),
        ("mod2", Role::Mod),
        ("member", Role::Member),
        ("member2", Role::Member),
    ]
    .into_iter()
    .enumerate()
    {
        let who = log.identity(10 + i as u8, &[head]);
        head = log.add(&owner, &who, &[who.id]);
        if role != Role::Member {
            head = log.role(&owner, &who, role, &[head]);
        }
        people.push((name, who));
    }
    let runs_it = people[4].1.id;
    for (i, name) in ["agent", "agent2"].into_iter().enumerate() {
        let who = log.identity_with(30 + i as u8, Some(runs_it), &[head]);
        head = log.add(&owner, &who, &[who.id]);
        people.push((name, who));
    }
    people.insert(0, ("owner", owner));
    Cast { log, people, head }
}

impl Cast {
    fn who(&self, name: &str) -> &Who {
        &self.people.iter().find(|(n, _)| *n == name).expect(name).1
    }

    /// The verdict on `body` written by `actor` on top of `parents`.
    fn verdict(&mut self, actor: &str, body: Body, parents: &[EntryId]) -> Option<Reason> {
        let at = self.people.iter().position(|(n, _)| *n == actor).unwrap();
        let id = self.log.write(&self.people[at].1, body, parents);
        let v = self.log.view().verdict(&id);
        self.log.entries.pop();
        match v {
            Some(Verdict::Valid) => None,
            other => Some(invalid(other)),
        }
    }
}

const ACTORS: [&str; 5] = ["owner", "admin", "mod", "member", "agent"];
/// The target columns: `self` is the actor.
const TARGETS: [&str; 6] = ["owner", "admin2", "mod2", "member2", "agent2", "self"];

/// `ok`: it counts. Anything else: refused for that reason.
fn code(r: &Option<Reason>) -> &'static str {
    match r {
        None => "ok",
        Some(Reason::InsufficientRank) => "rank",
        Some(Reason::OwnerImmune) => "owner",
        Some(Reason::SelfTarget) => "self",
        Some(Reason::AgentRole) => "agent",
        Some(Reason::NotBanned) => "notbanned",
        Some(Reason::AlreadyMember) => "already",
        Some(Reason::TargetNotMember) => "out",
        Some(Reason::TargetBanned) => "banned",
        Some(other) => panic!("unexpected {other:?}"),
    }
}

fn check_table(name: &str, table: [[&str; 6]; 5], body: impl Fn(IdentityId) -> Body) {
    let mut c = cast();
    let head = c.head;
    for (actor, row) in ACTORS.iter().zip(table) {
        for (target, want) in TARGETS.iter().zip(row) {
            let t = if *target == "self" { actor } else { target };
            let id = c.who(t).id;
            let got = c.verdict(actor, body(id), &[head]);
            assert_eq!(code(&got), want, "{name}: {actor} on {target}");
        }
    }
}

#[rustfmt::skip]
const PUT_OUT: [[&str; 6]; 5] = [
    // owner    admin2  mod2    member2 agent2  self
    ["owner",  "ok",   "ok",   "ok",   "ok",   "owner"], // owner
    ["owner",  "ok",   "ok",   "ok",   "ok",   "self"],  // admin
    ["owner",  "rank", "ok",   "ok",   "ok",   "self"],  // mod
    ["rank",   "rank", "rank", "rank", "rank", "rank"],  // member
    ["rank",   "rank", "rank", "rank", "rank", "rank"],  // agent
];

#[test]
fn who_may_remove_whom() {
    check_table("remove", PUT_OUT, |target| {
        Body::MemberRemove(MemberRemove { target })
    });
}

#[test]
fn who_may_ban_whom() {
    check_table("ban", PUT_OUT, |target| {
        Body::Ban(Ban {
            target,
            reason: None,
        })
    });
}

#[test]
#[rustfmt::skip]
fn who_may_make_whom_an_admin() {
    check_table("role admin", [
        ["owner", "ok",   "ok",   "ok",   "agent", "owner"],
        ["owner", "ok",   "ok",   "ok",   "agent", "ok"],
        ["rank",  "rank", "rank", "rank", "rank",  "rank"],
        ["rank",  "rank", "rank", "rank", "rank",  "rank"],
        ["rank",  "rank", "rank", "rank", "rank",  "rank"],
    ], |target| Body::RoleSet(RoleSet { target, role: Role::Admin }));
}

#[test]
#[rustfmt::skip]
fn who_may_make_whom_a_moderator() {
    check_table("role mod", [
        ["owner", "ok",   "ok",   "ok",   "agent", "owner"],
        ["owner", "ok",   "ok",   "ok",   "agent", "ok"],
        ["rank",  "rank", "rank", "rank", "rank",  "rank"],
        ["rank",  "rank", "rank", "rank", "rank",  "rank"],
        ["rank",  "rank", "rank", "rank", "rank",  "rank"],
    ], |target| Body::RoleSet(RoleSet { target, role: Role::Mod }));
}

#[test]
#[rustfmt::skip]
fn who_may_make_whom_a_plain_member() {
    check_table("role member", [
        ["owner", "ok",   "ok",   "ok",   "ok",   "owner"],
        ["owner", "ok",   "ok",   "ok",   "ok",   "ok"],
        ["rank",  "rank", "rank", "rank", "rank", "rank"],
        ["rank",  "rank", "rank", "rank", "rank", "rank"],
        ["rank",  "rank", "rank", "rank", "rank", "rank"],
    ], |target| Body::RoleSet(RoleSet { target, role: Role::Member }));
}

#[test]
fn nobody_may_hand_out_the_owner_role() {
    let mut c = cast();
    let head = c.head;
    let target = c.who("member2").id;
    for actor in ["owner", "admin"] {
        let r = c.verdict(
            actor,
            Body::RoleSet(RoleSet {
                target,
                role: Role::Owner,
            }),
            &[head],
        );
        assert_eq!(r, Some(Reason::CannotGrantOwner), "{actor}");
    }
}

#[test]
fn who_may_unban_and_who_may_let_back_in() {
    let mut c = cast();
    let head = c.head;
    // Someone who isn't banned can't be unbanned, whoever asks.
    let member2 = c.who("member2").id;
    for actor in ["owner", "admin", "mod"] {
        let r = c.verdict(actor, Body::Unban(Unban { target: member2 }), &[head]);
        assert_eq!(code(&r), "notbanned", "{actor}");
    }
    let out = c.log.write(
        &c.people[0].1,
        Body::Ban(Ban {
            target: member2,
            reason: None,
        }),
        &[head],
    );
    assert!(c.log.view().state_at(&[out]).is_banned(&member2));
    for (actor, want) in ACTORS.iter().zip(["ok", "ok", "ok", "rank", "rank"]) {
        let r = c.verdict(actor, Body::Unban(Unban { target: member2 }), &[out]);
        assert_eq!(code(&r), want, "unban by {actor}");
        // A ban must be lifted before anyone can add them.
        let add = c.verdict(
            actor,
            Body::MemberAdd(MemberAdd { identity: member2 }),
            &[out],
        );
        let want = if want == "ok" {
            Some(Reason::TargetBanned)
        } else {
            Some(Reason::InsufficientRank)
        };
        assert_eq!(add, want, "add by {actor}");
    }
}

#[test]
fn a_removed_person_can_be_added_again_without_an_unban() {
    let (mut log, owner, alice, _bob, carol, head) = community();
    let out = log.remove(&alice, &carol, &[head]);
    let late = log.rename(&carol, out, "x", &[out]);
    let unban = log.unban(&owner, &carol, &[out]);
    let back = log.add(&owner, &carol, &[out]);
    let view = log.view();
    assert_eq!(view.verdict(&out), Some(Verdict::Valid));
    let st = view.state_at(&[out]);
    assert!(!st.is_member(&carol.id) && !st.is_banned(&carol.id));
    assert_eq!(invalid(view.verdict(&late)), Reason::AuthorNotMember);
    assert_eq!(invalid(view.verdict(&unban)), Reason::NotBanned);
    assert_eq!(view.state_at(&[back]).role(&carol.id), Some(Role::Member));
}

/// Whoever they were before, someone who is out has no rank to protect
/// them.
#[test]
fn who_may_ban_someone_already_removed() {
    for target in ["admin2", "mod2", "member2", "agent2"] {
        let mut c = cast();
        let head = c.head;
        let t = c.who(target).id;
        let find = |c: &Cast, n: &str| c.people.iter().position(|(x, _)| *x == n).unwrap();
        let (own, at) = (find(&c, "owner"), find(&c, target));
        let out = c.log.remove(&c.people[own].1, &c.people[at].1, &[head]);
        let ban = || {
            Body::Ban(Ban {
                target: t,
                reason: None,
            })
        };
        for (actor, want) in ACTORS.iter().zip(["ok", "ok", "ok", "rank", "rank"]) {
            let r = c.verdict(actor, ban(), &[out]);
            assert_eq!(code(&r), want, "{actor} bans {target}, who is out");
            // There's nothing to remove, and no role to change.
            let r = c.verdict(
                actor,
                Body::MemberRemove(MemberRemove { target: t }),
                &[out],
            );
            let want = if want == "ok" { "out" } else { want };
            assert_eq!(code(&r), want, "{actor} removes {target}, who is out");
        }
        // They can't ban themselves, nor anyone else, from outside.
        for who in ["owner", "member", target] {
            let body = Body::Ban(Ban {
                target: c.who(who).id,
                reason: None,
            });
            let r = c.verdict(target, body, &[out]);
            assert!(r.is_some(), "{target} bans {who} from outside");
        }
        // It is a ban like any other: once, and nobody adds them.
        let mo = find(&c, "mod");
        let banned = c.log.ban(&c.people[mo].1, &c.people[at].1, &[out]);
        assert!(c.log.view().state().is_banned(&t));
        assert_eq!(code(&c.verdict("admin", ban(), &[banned])), "banned");
        let add = Body::MemberAdd(MemberAdd { identity: t });
        assert_eq!(code(&c.verdict("owner", add, &[banned])), "banned");
        let lifted = c.log.unban(&c.people[mo].1, &c.people[at].1, &[banned]);
        let st = c.log.view().state();
        assert!(!st.is_member(&t) && !st.is_banned(&t));
        let back = c.log.add(&c.people[own].1, &c.people[at].1, &[lifted]);
        assert_eq!(c.log.view().state_at(&[back]).role(&t), Some(Role::Member));
    }
}

#[test]
fn a_plain_member_cannot_ban_someone_already_removed() {
    let (mut log, owner, alice, bob, carol, head) = community();
    let out = log.remove(&owner, &bob, &[head]);
    let ban = log.ban(&carol, &bob, &[out]);
    let back = log.add(&alice, &bob, &[out]);
    let view = log.view();
    assert_eq!(invalid(view.verdict(&ban)), Reason::InsufficientRank);
    assert!(!view.state_at(&[ban]).is_banned(&bob.id));
    assert_eq!(view.verdict(&back), Some(Verdict::Valid));
    assert!(view.state().is_member(&bob.id));
}

#[test]
fn someone_nobody_has_heard_of_cannot_be_banned() {
    let mut c = cast();
    let head = c.head;
    // An identity that exists, but was made where the banner can't see it.
    let stranger = c.log.identity(60, &[head]);
    let body = || {
        Body::Ban(Ban {
            target: stranger.id,
            reason: None,
        })
    };
    let r = c.verdict("owner", body(), &[head]);
    assert_eq!(r, Some(Reason::UnknownIdentity));
    // One who is known but was never let in can be, and then isn't let in.
    let seen = stranger.id;
    assert_eq!(c.verdict("mod", body(), &[seen]), None);
}

#[test]
fn a_ban_of_someone_removed_beats_a_concurrent_re_add_in_either_order() {
    // Whoever lets them back in, up to the owner, and whoever bans.
    for (banner, adder) in [
        ("mod", "owner"),
        ("mod", "admin"),
        ("mod", "mod2"),
        ("admin", "mod"),
        ("owner", "mod"),
    ] {
        let mut c = cast();
        let head = c.head;
        let find = |c: &Cast, n: &str| c.people.iter().position(|(x, _)| *x == n).unwrap();
        let (b, a) = (find(&c, banner), find(&c, adder));
        let (own, t) = (find(&c, "owner"), find(&c, "member2"));
        let id = c.people[t].1.id;
        let out = c.log.remove(&c.people[own].1, &c.people[t].1, &[head]);
        let ban = c.log.ban(&c.people[b].1, &c.people[t].1, &[out]);
        let back = c.log.add(&c.people[a].1, &c.people[t].1, &[out]);
        // What they do once back in doesn't help them either.
        let act = c.log.rename(&c.people[t].1, back, "x", &[back]);

        let ban_first = c.log.entries.clone();
        let mut add_first = ban_first.clone();
        let at = |id: EntryId| ban_first.iter().position(|e| e.id() == id).unwrap();
        let moved = add_first.remove(at(ban));
        add_first.push(moved);
        assert!(at(ban) < at(back), "the orders differ");
        for (order, entries) in [("ban first", ban_first.clone()), ("add first", add_first)] {
            let what = format!("{banner} bans, {adder} adds, {order}");
            let view = MembershipView::build(entries).unwrap();
            assert_eq!(view.verdict(&ban), Some(Verdict::Valid), "{what}");
            assert!(view.state().is_banned(&id), "{what}");
            assert!(!view.is_effective(&act), "{what}");
        }
        // Someone holding only the add has them in, until the ban arrives.
        let before = c.log.view().as_of(&[back]).unwrap();
        assert!(before.state().is_member(&id));
    }
}

/// Carol is removed. Alice, who knows, bans her; meanwhile she is let back
/// in, made an admin, and bans alice. Both bans wait for the owner, but at
/// the point where alice wrote hers, carol was out and stays so: otherwise
/// carol could write messages citing it.
#[test]
fn a_held_ban_of_someone_removed_does_not_let_them_in() {
    let (mut log, owner, alice, bob, carol, head) = community();
    let out = log.remove(&owner, &carol, &[head]);
    let ban = log.ban(&alice, &carol, &[out]);
    let back = log.add(&owner, &carol, &[out]);
    let admin = log.role(&bob, &carol, Role::Admin, &[back]);
    let hers = log.ban(&carol, &alice, &[admin]);
    let view = log.view();
    assert_eq!(view.verdict(&ban), Some(Verdict::Contested));
    assert_eq!(view.verdict(&hers), Some(Verdict::Contested));
    assert!(!view.state_at(&[ban]).is_member(&carol.id));
    let st = view.state();
    assert_eq!(st.role(&carol.id), Some(Role::Member));
    assert!(st.has_pending(&carol.id) && st.has_pending(&alice.id));
    // The owner lifts alice's ban having seen only that: lifting a ban
    // never lets anyone in, whatever turns up later.
    let lifted = log.unban(&owner, &carol, &[ban]);
    let view = log.view();
    assert!(!view.state_at(&[lifted]).is_member(&carol.id));
}

#[test]
fn coming_back_does_not_bring_the_old_role_back() {
    let (mut log, owner, alice, bob, _carol, head) = community();
    let out = log.remove(&alice, &bob, &[head]);
    let back = log.add(&owner, &bob, &[out]);
    assert_eq!(
        log.view().state_at(&[back]).role(&bob.id),
        Some(Role::Member)
    );
}

#[test]
fn a_removal_voids_what_they_did_meanwhile() {
    let (mut log, _owner, alice, bob, carol, head) = community();
    let out = log.remove(&alice, &bob, &[head]);
    let ban = log.ban(&bob, &carol, &[head]);
    let view = log.view();
    assert_eq!(view.verdict(&out), Some(Verdict::Valid));
    assert_eq!(invalid(view.verdict(&ban)), Reason::ConcurrentRemoval(out));
    assert!(view.state().is_member(&carol.id));
}

#[test]
fn remove_and_ban_at_once_is_a_ban_whatever_the_ranks() {
    // Every pairing of who removes and who bans, the owner included.
    for (remover, banner) in [
        ("owner", "mod"),
        ("owner", "admin"),
        ("admin", "mod"),
        ("mod", "admin"),
        ("mod", "owner"),
        ("mod", "mod2"),
    ] {
        let mut c = cast();
        let head = c.head;
        let t = c.who("member2").id;
        let r = c.people.iter().position(|(n, _)| *n == remover).unwrap();
        let b = c.people.iter().position(|(n, _)| *n == banner).unwrap();
        let rm = c.log.write(
            &c.people[r].1,
            Body::MemberRemove(MemberRemove { target: t }),
            &[head],
        );
        let ban = c.log.write(
            &c.people[b].1,
            Body::Ban(Ban {
                target: t,
                reason: None,
            }),
            &[head],
        );
        let view = c.log.view();
        assert_eq!(view.verdict(&rm), Some(Verdict::Valid), "{remover}");
        assert_eq!(view.verdict(&ban), Some(Verdict::Valid), "{banner}");
        assert!(view.state().is_banned(&t), "{remover} vs {banner}");
    }
}

#[test]
fn remove_vs_role_change_goes_by_rank_then_out() {
    // The owner promotes carol while alice (an admin) removes her: the
    // owner's word counts, as it does against a ban.
    let (mut log, owner, alice, bob, carol, head) = community();
    let promote = log.role(&owner, &carol, Role::Mod, &[head]);
    let out = log.remove(&alice, &carol, &[head]);
    let view = log.view();
    assert_eq!(invalid(view.verdict(&out)), Reason::Outranked(promote));
    assert_eq!(view.state().role(&carol.id), Some(Role::Mod));

    // At the same rank, the more restrictive one: she's out.
    let (mut log2, _o, alice2, bob2, carol2, head2) = community();
    log2.role(&alice2, &carol2, Role::Mod, &[head2]);
    log2.remove(&bob2, &carol2, &[head2]);
    let st = log2.view().state();
    assert!(!st.is_member(&carol2.id) && !st.is_banned(&carol2.id));
    let _ = bob;
}

#[test]
fn a_re_add_never_undoes_a_concurrent_removal_or_ban() {
    // Two moderators act on dave at once; someone who saw only the first
    // lets him back in at a higher rank (as the server does for anyone
    // with a working link).
    for ban in [false, true] {
        let mut c = cast();
        let head = c.head;
        let t = c.people.iter().position(|(n, _)| *n == "member2").unwrap();
        let find = |c: &Cast, n: &str| c.people.iter().position(|(x, _)| *x == n).unwrap();
        let (m1, m2, own) = (find(&c, "mod"), find(&c, "mod2"), find(&c, "owner"));
        let first = c.log.remove(&c.people[m1].1, &c.people[t].1, &[head]);
        let again = c.log.add(&c.people[own].1, &c.people[t].1, &[first]);
        let second = if ban {
            c.log.ban(&c.people[m2].1, &c.people[t].1, &[head])
        } else {
            c.log.remove(&c.people[m2].1, &c.people[t].1, &[head])
        };
        let view = c.log.view();
        assert_eq!(view.verdict(&again), Some(Verdict::Valid));
        assert_eq!(view.verdict(&second), Some(Verdict::Valid));
        let id = c.people[t].1.id;
        assert!(!view.state().is_member(&id), "ban: {ban}");
        assert_eq!(view.state().is_banned(&id), ban);
        // Seen by everyone, they can be let in again (after an unban).
        let mut at = vec![again, second];
        if ban {
            at = vec![c.log.unban(&c.people[own].1, &c.people[t].1, &at)];
        }
        let back = c.log.add(&c.people[own].1, &c.people[t].1, &at);
        assert!(c.log.view().state_at(&[back]).is_member(&id));
    }
}

#[test]
fn an_unban_by_a_higher_rank_still_beats_a_concurrent_ban() {
    let (mut log, owner, alice, _bob, carol, head) = community();
    let dave = log.identity(40, &[head]);
    let d1 = log.add(&owner, &dave, &[dave.id]);
    let d2 = log.role(&owner, &dave, Role::Mod, &[d1]);
    let b1 = log.ban(&alice, &carol, &[d2]);
    let b2 = log.ban(&dave, &carol, &[d2]);
    let lifted = log.unban(&owner, &carol, &[b1]);
    let view = log.view();
    assert_eq!(invalid(view.verdict(&b2)), Reason::Outranked(lifted));
    assert!(!view.state().is_banned(&carol.id));
}

#[test]
fn admins_removing_each_other_wait_for_the_owner() {
    for (a_bans, b_bans) in [(false, false), (true, false), (false, true)] {
        let (mut log, owner, alice, bob, carol, head) = community();
        let act = |log: &mut Log, ban, by: &Who, on: &Who| {
            if ban {
                log.ban(by, on, &[head])
            } else {
                log.remove(by, on, &[head])
            }
        };
        let ab = act(&mut log, a_bans, &alice, &bob);
        let ba = act(&mut log, b_bans, &bob, &alice);
        let view = log.view();
        assert_eq!(view.verdict(&ab), Some(Verdict::Contested));
        assert_eq!(view.verdict(&ba), Some(Verdict::Contested));
        let st = view.state();
        for who in [&alice, &bob] {
            assert_eq!(st.role(&who.id), Some(Role::Member));
            assert!(st.has_pending(&who.id));
        }
        let kind = |t: IdentityId| st.pending.iter().find(|p| p.target == t).unwrap().remove;
        assert_eq!(kind(bob.id), !a_bans);
        assert_eq!(kind(alice.id), !b_bans);

        // The owner upholds one (as a removal) and dismisses the other.
        let uphold = log.remove(&owner, &bob, &[ab, ba]);
        let dismiss = log.unban(&owner, &alice, &[uphold]);
        // Nobody else may.
        let meddle = log.remove(&carol, &bob, &[ab, ba]);
        let view = log.view();
        assert_eq!(invalid(view.verdict(&meddle)), Reason::InsufficientRank);
        let st = view.state_at(&[dismiss]);
        assert!(!st.is_member(&bob.id) && !st.is_banned(&bob.id));
        assert_eq!(st.role(&alice.id), Some(Role::Member));
        assert!(st.pending.is_empty());
    }
}

/// Someone being put out by a higher rank can sign entries that depend on
/// each other and on their removal, as if they hadn't heard of it. Until
/// spike 10 that made the whole lot an unresolvable cycle, and the removal
/// itself fell with it.
#[test]
fn nobody_escapes_a_higher_rank_by_tying_a_knot() {
    // (who acts, on whom)
    for (by, on) in [("owner", "admin"), ("owner", "mod"), ("admin", "mod")] {
        for way in ["ban", "remove", "demote"] {
            for knot in [
                "own role",
                "grab a role, hit back",
                "hit back",
                "grabbed a role before, hit back",
            ] {
                let mut c = cast();
                let head = c.head;
                let find = |c: &Cast, n: &str| c.people.iter().position(|(x, _)| *x == n).unwrap();
                let (b, t) = (find(&c, by), find(&c, on));
                let (by_id, t_id) = (c.people[b].1.id, c.people[t].1.id);
                let act = match way {
                    "ban" => c.log.ban(&c.people[b].1, &c.people[t].1, &[head]),
                    "remove" => c.log.remove(&c.people[b].1, &c.people[t].1, &[head]),
                    _ => c
                        .log
                        .role(&c.people[b].1, &c.people[t].1, Role::Member, &[head]),
                };
                // Something they could do before, and what builds on it.
                let member = find(&c, "member2");
                let start = if knot.starts_with("grabbed") {
                    // Refused at once, so it is no part of the knot.
                    c.log
                        .role(&c.people[t].1, &c.people[t].1, Role::Admin, &[head])
                } else {
                    head
                };
                let first = c.log.remove(&c.people[t].1, &c.people[member].1, &[start]);
                let mut last = first;
                if ["own role", "grab a role, hit back"].contains(&knot) {
                    last = c
                        .log
                        .role(&c.people[t].1, &c.people[t].1, Role::Admin, &[last]);
                }
                if knot != "own role" {
                    last = c.log.ban(&c.people[t].1, &c.people[b].1, &[last]);
                }
                let what = format!("{by}, {way} {on}, {knot}");
                let view = c.log.view();
                assert_eq!(view.verdict(&act), Some(Verdict::Valid), "{what}");
                assert!(!view.is_effective(&first), "{what}");
                assert!(!view.is_effective(&last), "{what}");
                let st = view.state();
                assert!(st.role(&t_id) <= Some(Role::Member), "{what}");
                assert_eq!(st.is_member(&t_id), way == "demote", "{what}");
                assert!(st.role(&by_id) >= Some(Role::Admin), "{what}");
                assert!(st.pending.is_empty(), "{what}");
            }
        }
    }
}

/// A knot can also run through what someone else did before: bob's rename,
/// which the owner had seen when banning carol, and which carol attacks.
#[test]
fn a_knot_through_somebody_elses_entry_does_not_hold_either() {
    let (mut log, owner, _alice, bob, carol, head) = community();
    let admin = log.role(&owner, &carol, Role::Admin, &[head]);
    let ch = log.channel(&owner, "general", &[admin]);
    let rename = log.rename(&bob, ch, "lobby", &[ch]);
    let ban = log.ban(&owner, &carol, &[rename]);
    let first = log.rename(&carol, ch, "x", &[ch]);
    let own = log.role(&carol, &carol, Role::Admin, &[first]);
    log.ban(&carol, &bob, &[own]);
    let view = log.view();
    assert_eq!(view.verdict(&ban), Some(Verdict::Valid));
    let st = view.state();
    assert!(st.is_banned(&carol.id));
    assert_eq!(st.role(&bob.id), Some(Role::Admin));
}

/// Nobody is up to anything here, but each ban has to wait for the other
/// side's first one if they are taken for rivals.
#[test]
fn two_people_banning_the_same_two_in_opposite_order_both_count() {
    for (a, b) in [
        ("admin", "admin2"),
        ("mod", "mod2"),
        ("mod", "admin"),
        ("owner", "owner"),
    ] {
        let mut c = cast();
        let head = c.head;
        let find = |c: &Cast, n: &str| c.people.iter().position(|(x, _)| *x == n).unwrap();
        let (a, b) = (find(&c, a), find(&c, b));
        let (x, y) = (find(&c, "member"), find(&c, "member2"));
        let mut all = Vec::new();
        for (by, first, second) in [(a, x, y), (b, y, x)] {
            let one = c.log.ban(&c.people[by].1, &c.people[first].1, &[head]);
            let two = c.log.ban(&c.people[by].1, &c.people[second].1, &[one]);
            all.extend([one, two]);
        }
        let view = c.log.view();
        for e in all {
            assert_eq!(view.verdict(&e), Some(Verdict::Valid));
        }
        for t in [x, y] {
            assert!(view.state().is_banned(&c.people[t].1.id));
        }
    }
}

/// At the same rank both bans wait for the owner (more in
/// `quarrels`). The owner's own ban settles it.
#[test]
fn a_knot_at_equal_rank_waits_until_the_owner_acts() {
    let (mut log, owner, alice, bob, carol, head) = community();
    let hers = log.ban(&alice, &bob, &[head]);
    let first = log.remove(&bob, &carol, &[head]);
    let his = log.ban(&bob, &alice, &[first]);
    let view = log.view();
    for e in [hers, his] {
        assert_eq!(view.verdict(&e), Some(Verdict::Contested));
    }
    assert!(!view.is_effective(&first));
    assert_eq!(view.state().pending.len(), 2);
    let last = log.ban(&owner, &bob, &[hers, his]);
    // More of the same from bob, as if he hadn't heard.
    let again = log.remove(&bob, &carol, &[head, his]);
    log.role(&bob, &bob, Role::Admin, &[again]);
    let view = log.view();
    assert_eq!(view.verdict(&last), Some(Verdict::Valid));
    assert!(view.state().is_banned(&bob.id));
    assert!(view.state().is_member(&carol.id));
}

#[test]
fn content_around_a_removal_is_flagged_and_after_it_refused() {
    let (mut log, owner, alice, _bob, carol, head) = community();
    let ch = log.channel(&owner, "general", &[head]);
    let out = log.remove(&alice, &carol, &[ch]);
    let other = log.rename(&owner, ch, "lobby", &[ch]);
    let view = log.view();
    let check = |heads: &[EntryId]| {
        view.check_content(&carol.id, &carol.key.public(), heads, &ch)
            .verdict
    };
    assert_eq!(check(&[ch]), ContentVerdict::Valid);
    assert_eq!(
        check(&[other]),
        ContentVerdict::Flagged(ContentFlag::ConcurrentWithRemoval)
    );
    assert_eq!(
        check(&[out]),
        ContentVerdict::Invalid(ContentReason::NotAMember)
    );
    // Spike 8's anchoring sees it as a cut-off.
    let set = view.graph().closure_of_ids(&[ch]);
    let cuts = view.cut_offs(&carol.id, &carol.key.public(), &set);
    assert_eq!(cuts, vec![view.graph().idx(&out).unwrap()]);
}

#[test]
fn an_agent_stops_when_its_owner_is_removed() {
    let (mut log, owner, alice, _bob, carol, head) = community();
    let ch = log.channel(&owner, "general", &[head]);
    let bot = log.identity_with(50, Some(carol.id), &[ch]);
    let added = log.add(&owner, &bot, &[bot.id]);
    let cert = log.write(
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
        &[added],
    );
    let out = log.remove(&alice, &carol, &[cert]);
    let view = log.view();
    let check = |heads: &[EntryId]| {
        view.check_content(&bot.id, &bot.key.public(), heads, &ch)
            .verdict
    };
    assert_eq!(check(&[cert]), ContentVerdict::Valid);
    assert_eq!(
        check(&[out]),
        ContentVerdict::Invalid(ContentReason::AgentOwnerNotMember)
    );
    let access = agent_access(&view, &view.state(), &bot.id, &ch).unwrap();
    assert!(!access.read, "no keys either");
    let set = view.graph().closure_of_ids(&[cert]);
    assert_eq!(
        view.cut_offs(&bot.id, &bot.key.public(), &set),
        vec![view.graph().idx(&out).unwrap()]
    );
}

#[test]
fn the_moderation_log_lists_what_counts_in_plain_order() {
    let (mut log, owner, alice, bob, carol, head) = community();
    let forged = log.remove(&carol, &bob, &[head]);
    let promote = log.role(&owner, &carol, Role::Mod, &[head]);
    let ban = log.ban(&alice, &carol, &[promote]);
    let unban = log.unban(&alice, &carol, &[ban]);
    let out = log.remove(&alice, &bob, &[unban]);
    let events = log.view().moderation_events();
    let got: Vec<_> = events
        .iter()
        .skip_while(|e| e.id != promote)
        .map(|e| (e.id, e.by, e.target, e.action, e.held))
        .collect();
    assert!(
        !events.iter().any(|e| e.id == forged),
        "forgeries don't count"
    );
    let role = ModAction::Role {
        from: Role::Member,
        to: Role::Mod,
    };
    assert_eq!(
        got,
        vec![
            (promote, owner.id, carol.id, role, false),
            (ban, alice.id, carol.id, ModAction::Banned, false),
            (unban, alice.id, carol.id, ModAction::Unbanned, false),
            (out, alice.id, bob.id, ModAction::Removed, false),
        ]
    );
}
