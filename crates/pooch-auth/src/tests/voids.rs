//! `void`: the owner declares chosen bans, removals and demotions void, as
//! if they had never been. What it can do, and what it can't be used for.
//!
//! Alice and Bob are admins, Carol is a member.

use super::before::Tally;
use super::same::{Dice, cases, compare, compare_known, first_case, history_with_voids};
use super::*;

impl Log {
    fn void(&mut self, by: &Who, entries: &[EntryId], parents: &[EntryId]) -> EntryId {
        let mut entries = entries.to_vec();
        entries.sort();
        self.write(by, Body::Void(Void { entries }), parents)
    }

    /// The entry one later than the last.
    fn state(&self) -> CommunityState {
        self.view().state()
    }
}

fn role_in(log: &Log, who: &Who) -> Option<Role> {
    log.state().role(&who.id)
}

/// Bob bans Alice as if from before all that she did, and goes on working.
/// What she did counts again, and so does what he did since.
#[test]
fn a_void_undoes_an_old_ban_and_nothing_else() {
    let (mut log, owner, alice, bob, carol, head) = community();
    let garden = log.channel(&alice, "garden", &[head]);
    let made = log.role(&alice, &carol, Role::Mod, &[garden]);
    let ban = log.ban(&bob, &alice, &[head]);
    let later = log.channel(&bob, "later", &[made, ban]);
    assert_eq!(role_in(&log, &alice), None);
    assert!(!log.state().channels.contains_key(&garden));

    let void = log.void(&owner, &[ban], &[later]);
    let view = log.view();
    assert_eq!(view.verdict(&void), Some(Verdict::Valid));
    assert_eq!(invalid(view.verdict(&ban)), Reason::DeclaredVoid(void));
    for e in [garden, made, later] {
        assert_eq!(view.verdict(&e), Some(Verdict::Valid));
    }
    assert_eq!(role_in(&log, &alice), Some(Role::Admin));
    assert_eq!(
        role_in(&log, &bob),
        Some(Role::Admin),
        "it is about the ban"
    );
    assert_eq!(role_in(&log, &carol), Some(Role::Mod));
}

/// The same for the other two that void what somebody did.
#[test]
fn a_void_undoes_removals_and_demotions() {
    for (n, out) in [
        |log: &mut Log, by: &Who, who: &Who, on| log.remove(by, who, &[on]),
        |log: &mut Log, by: &Who, who: &Who, on| log.role(by, who, Role::Member, &[on]),
        |log: &mut Log, by: &Who, who: &Who, on| log.role(by, who, Role::Mod, &[on]),
    ]
    .into_iter()
    .enumerate()
    {
        let (mut log, owner, alice, bob, _, head) = community();
        let garden = log.channel(&alice, "garden", &[head]);
        let out = out(&mut log, &bob, &alice, head);
        assert!(!log.state().channels.contains_key(&garden), "way {n}");
        log.void(&owner, &[out], &[garden, out]);
        assert!(log.state().channels.contains_key(&garden), "way {n}");
        assert_eq!(role_in(&log, &alice), Some(Role::Admin), "way {n}");
    }
}

/// Neither an admin nor whoever is banned.
#[test]
fn nobody_but_the_owner_declares_anything_void() {
    let (mut log, _owner, alice, bob, carol, head) = community();
    let ban = log.ban(&bob, &carol, &[head]);
    for who in [&alice, &bob, &carol] {
        let void = log.void(who, &[ban], &[ban]);
        let view = log.view();
        assert_eq!(invalid(view.verdict(&void)), Reason::InsufficientRank);
        assert_eq!(view.verdict(&ban), Some(Verdict::Valid));
    }
}

/// Nor with the owner's name on it: that takes a device of theirs.
#[test]
fn a_void_takes_a_device_of_the_owners() {
    let (mut log, owner, _alice, bob, carol, head) = community();
    let ban = log.ban(&bob, &carol, &[head]);
    let body = Body::Void(Void { entries: vec![ban] });
    let void = log.write_ts(&bob.key, owner.id, body, &[ban], 0);
    let view = log.view();
    assert_eq!(invalid(view.verdict(&void)), Reason::DeviceNotValid);
    assert_eq!(view.verdict(&ban), Some(Verdict::Valid));
}

/// Everything else stays out of reach: who is a member, who was given a
/// role, what others lifted, channels, people, other voids. One such entry
/// in the list, and none of it counts.
#[test]
fn only_bans_removals_and_demotions_can_be_void() {
    let (mut log, owner, alice, bob, carol, head) = community();
    let add = log.entries[4].id();
    let made = log.role(&owner, &carol, Role::Admin, &[head]);
    let ban = log.ban(&bob, &alice, &[made]);
    let unban = log.unban(&owner, &alice, &[ban]);
    let garden = log.channel(&bob, "garden", &[unban]);
    let first = log.void(&owner, &[ban], &[garden]);
    let last = log.channel(&bob, "last", &[first]);
    for other in [log.genesis(), add, made, unban, garden, carol.id, first] {
        let mut then = Log {
            entries: log.entries.clone(),
            community: log.community,
            seq: log.seq.clone(),
        };
        let more = then.ban(&bob, &carol, &[last]);
        let void = then.void(&owner, &[more, other], &[more]);
        let view = then.view();
        assert_eq!(invalid(view.verdict(&void)), Reason::NotVoidable(other));
        for (n, e) in log.entries.iter().enumerate() {
            assert_eq!(view.verdict(&e.id()), log.view().verdict(&e.id()), "{n}");
        }
        assert_eq!(view.verdict(&more), Some(Verdict::Valid));
    }
}

/// It is about what the owner had seen: not about something that isn't
/// known, and not about what crosses it. That says the same on a device
/// that has both.
#[test]
fn a_void_lists_only_what_came_before_it() {
    let (mut log, owner, _alice, bob, carol, head) = community();
    let ban = log.ban(&bob, &carol, &[head]);
    let nobody = Hash([7; 32]);
    for (entry, on) in [(ban, head), (nobody, ban)] {
        let void = log.void(&owner, &[entry], &[on]);
        let view = log.view();
        assert_eq!(invalid(view.verdict(&void)), Reason::NotVoidable(entry));
        assert_eq!(view.verdict(&ban), Some(Verdict::Valid));
    }
}

/// A stolen device of the owner's lifts Bob's ban of Mal. Once it was
/// removed, it can't, not even as if from before. What it did before that
/// stays, as everything it did, and the owner bans again.
#[test]
fn a_stolen_device_of_the_owners() {
    let (mut log, owner, _alice, bob, carol, head) = community();
    let phone = Who {
        key: key(2),
        id: owner.id,
    };
    let device = phone.key.public();
    let on = log.write(&owner, Body::DeviceAdd(DeviceChange { device }), &[head]);
    let ban = log.ban(&bob, &carol, &[on]);
    let remove = Body::DeviceRemove(DeviceChange { device });
    let gone = log.write(&owner, remove.clone(), &[ban]);
    let old = log.void(&phone, &[ban], &[ban]);
    let new = log.void(&phone, &[ban], &[gone]);
    let view = log.view();
    assert_eq!(
        invalid(view.verdict(&old)),
        Reason::DeviceRevokedConcurrently
    );
    assert_eq!(invalid(view.verdict(&new)), Reason::DeviceNotValid);
    assert_eq!(view.verdict(&ban), Some(Verdict::Valid));

    // The owner notices later.
    log.entries.truncate(log.entries.len() - 3);
    let void = log.void(&phone, &[ban], &[ban]);
    let gone = log.write(&owner, remove, &[void]);
    assert!(log.state().is_member(&carol.id), "it did that in time");
    log.ban(&owner, &carol, &[gone]);
    assert!(log.state().is_banned(&carol.id));
}

/// The recovery code overrules it like everything that wasn't known then.
#[test]
fn a_void_slipped_in_before_a_recovery() {
    let (mut log, owner, _alice, bob, carol, head) = community();
    let ban = log.ban(&bob, &carol, &[head]);
    let body = Body::IdentityRecover(IdentityRecover {
        next: key(120).public(),
        devices: Some(vec![key(3).public()]),
    });
    log.write_ts(&key(FOUNDER_CODE), owner.id, body, &[ban], 0);
    let void = log.void(&owner, &[ban], &[ban]);
    let view = log.view();
    assert_eq!(invalid(view.verdict(&void)), Reason::Overruled);
    assert_eq!(view.verdict(&ban), Some(Verdict::Valid));
}

/// Two people banned Carol, or one of them after the other. Only what is
/// listed is void.
#[test]
fn somebody_banned_twice_stays_out_until_both_are_void() {
    let (mut log, owner, alice, bob, carol, head) = community();
    let one = log.ban(&alice, &carol, &[head]);
    let two = log.ban(&bob, &carol, &[head]);
    let first = log.void(&owner, &[one], &[one, two]);
    assert!(log.state().is_banned(&carol.id));
    log.void(&owner, &[two], &[first]);
    assert!(log.state().is_member(&carol.id));

    let (mut log, owner, alice, bob, carol, head) = community();
    let one = log.ban(&alice, &carol, &[head]);
    let back = log.unban(&owner, &carol, &[one]);
    let two = log.ban(&bob, &carol, &[back]);
    log.void(&owner, &[one], &[two]);
    assert!(log.state().is_banned(&carol.id), "that was another time");
}

/// The owner decides on two devices at once. What the other one signed
/// isn't on the list, so it stands: a ban stays the stronger word.
#[test]
fn a_void_doesnt_reach_what_crosses_it() {
    let (mut log, owner, alice, bob, carol, head) = community();
    let ban = log.ban(&bob, &carol, &[head]);
    let up = log.unban(&owner, &carol, &[ban]);
    let again = log.ban(&owner, &carol, &[up]);
    log.void(&owner, &[ban], &[up]);
    let view = log.view();
    assert_eq!(view.verdict(&again), Some(Verdict::Valid));
    assert!(log.state().is_banned(&carol.id));
    // Somebody else's ban at the same time stands as well.
    log.entries.truncate(log.entries.len() - 3);
    log.ban(&alice, &carol, &[head]);
    log.void(&owner, &[ban], &[ban]);
    assert!(log.state().is_banned(&carol.id));
}

/// Two voids at once, in any order and also of the same ban, do what both
/// say. The reason names the one with the lower ID.
#[test]
fn voids_add_up() {
    let (mut log, owner, alice, bob, carol, head) = community();
    let one = log.ban(&bob, &carol, &[head]);
    let two = log.role(&bob, &alice, Role::Member, &[head]);
    let on = [one, two];
    let a = log.void(&owner, &[one], &on);
    let b = log.void(&owner, &[one, two], &on);
    for _ in 0..2 {
        let view = log.view();
        assert_eq!(invalid(view.verdict(&one)), Reason::DeclaredVoid(a.min(b)));
        assert_eq!(invalid(view.verdict(&two)), Reason::DeclaredVoid(b));
        assert!(view.state().is_member(&carol.id));
        assert_eq!(view.state().role(&alice.id), Some(Role::Admin));
        let len = log.entries.len();
        log.entries.swap(len - 1, len - 2);
    }
}

/// Whoever was removed and has joined again is back with the role they had.
/// What was built on the removal and makes no sense now counts for nothing,
/// and takes nobody else along.
#[test]
fn what_was_built_on_the_ban() {
    let (mut log, owner, alice, bob, carol, head) = community();
    let out = log.ban(&bob, &alice, &[head]);
    let up = log.unban(&owner, &alice, &[out]);
    let add = log.add(&owner, &alice, &[up]);
    let dave = log.identity(40, &[add]);
    let joined = log.add(&bob, &dave, &[dave.id]);
    let garden = log.channel(&bob, "garden", &[joined]);
    assert_eq!(role_in(&log, &alice), Some(Role::Member));
    log.void(&owner, &[out], &[garden]);
    let view = log.view();
    assert_eq!(invalid(view.verdict(&up)), Reason::NotBanned);
    assert_eq!(invalid(view.verdict(&add)), Reason::AlreadyMember);
    assert_eq!(role_in(&log, &alice), Some(Role::Admin));
    for who in [&bob, &carol, &dave] {
        assert!(view.state().is_member(&who.id));
    }
    assert!(view.state().channels.contains_key(&garden));
}

/// What comes back can put out others: what Alice had done counts, whatever
/// it is, also if she wrote it after she was banned and as if from before.
/// The rules can't tell. (Written down as a gap.)
#[test]
fn what_comes_back_counts_whatever_it_is() {
    let (mut log, owner, alice, bob, carol, head) = community();
    let ban = log.ban(&bob, &alice, &[head]);
    let later = log.role(&bob, &carol, Role::Mod, &[ban]);
    let hers = log.ban(&alice, &bob, &[head]);
    // (Two who ban each other wait for the owner. Of the two, only one is
    // void.)
    let void = log.void(&owner, &[ban], &[later, hers]);
    let view = log.view();
    assert_eq!(view.verdict(&hers), Some(Verdict::Valid));
    assert!(view.state().is_banned(&bob.id));
    assert_eq!(
        invalid(view.verdict(&later)),
        Reason::ConcurrentRemoval(hers)
    );
    // The owner can add that one.
    log.void(&owner, &[hers], &[void]);
    let view = log.view();
    assert_eq!(view.verdict(&later), Some(Verdict::Valid));
    assert_eq!(role_in(&log, &alice), Some(Role::Admin));
    assert_eq!(role_in(&log, &bob), Some(Role::Admin));
}

/// Nobody can keep it from working by tying the ban into a knot: what is
/// void is looked at no further.
#[test]
fn a_void_ban_ties_no_knot() {
    let (mut log, owner, alice, bob, carol, head) = community();
    let garden = log.channel(&alice, "garden", &[head]);
    let up = log.role(&bob, &carol, Role::Admin, &[head]);
    let theirs = log.ban(&alice, &bob, &[garden]);
    let ban = log.ban(&carol, &alice, &[up]);
    let own = log.role(&bob, &alice, Role::Member, &[head]);
    let on = [theirs, ban, own];
    log.void(&owner, &on, &on);
    let view = log.view();
    for e in on {
        assert!(matches!(invalid(view.verdict(&e)), Reason::DeclaredVoid(_)));
    }
    for e in [garden, up] {
        assert_eq!(view.verdict(&e), Some(Verdict::Valid));
    }
}

/// Two halves work apart. Here Bob makes Alice a moderator, she bans Tom,
/// who is one too, and the owner lifts that ban. There Kim makes Tom an
/// admin, and he bans Bob. Each of them was right by what they knew.
struct Halves {
    log: Log,
    owner: Who,
    alice: Who,
    bob: Who,
    tom: Who,
    /// Bob's demotion of Alice, her ban of Tom, and the owner's word on it.
    here: [EntryId; 3],
    /// Kim's promotion of Tom, and his ban of Bob.
    there: [EntryId; 2],
}

/// Alice signs her ban with a second device, `key(11)`.
fn two_halves() -> Halves {
    let (mut log, owner, alice, bob, tom, head) = community();
    let kim = log.identity(40, &[head]);
    let on = log.add(&owner, &kim, &[kim.id]);
    let on = log.role(&owner, &kim, Role::Admin, &[on]);
    let on = log.role(&owner, &tom, Role::Mod, &[on]);
    let phone = Who {
        key: key(11),
        id: alice.id,
    };
    let device = phone.key.public();
    let start = log.write(&alice, Body::DeviceAdd(DeviceChange { device }), &[on]);
    let down = log.role(&bob, &alice, Role::Mod, &[start]);
    let ban = log.ban(&phone, &tom, &[down]);
    let lifted = log.unban(&owner, &tom, &[ban]);
    let up = log.role(&kim, &tom, Role::Admin, &[start]);
    let theirs = log.ban(&tom, &bob, &[up]);
    Halves {
        log,
        owner,
        alice,
        bob,
        tom,
        here: [down, ban, lifted],
        there: [up, theirs],
    }
}

/// What came of it if Alice's ban had never been written.
fn as_without_the_ban(h: &Halves) {
    let view = h.log.view();
    let [down, _, lifted] = h.here;
    for e in h.there {
        assert_eq!(view.verdict(&e), Some(Verdict::Valid));
    }
    assert_eq!(
        invalid(view.verdict(&down)),
        Reason::ConcurrentRemoval(h.there[1])
    );
    assert_eq!(invalid(view.verdict(&lifted)), Reason::NotBanned);
    assert_eq!(role_in(&h.log, &h.tom), Some(Role::Admin));
    assert_eq!(role_in(&h.log, &h.alice), Some(Role::Admin));
    assert!(view.state().is_banned(&h.bob.id));
}

/// All five wait for each other in a ring, and only through Alice's ban.
/// Once that is void, nothing is left of the ring, and Kim's and Tom's work
/// counts.
#[test]
fn a_void_ban_is_no_link_in_a_knot() {
    let mut h = two_halves();
    let view = h.log.view();
    for e in &h.log.entries[h.log.entries.len() - 5..] {
        assert!(view.counted_when_signed(e), "the door takes them");
    }
    let [_, ban, lifted] = h.here;
    let void = h.log.void(&h.owner, &[ban], &[lifted, h.there[1]]);
    let view = h.log.view();
    assert_eq!(invalid(view.verdict(&ban)), Reason::DeclaredVoid(void));
    as_without_the_ban(&h);
}

/// The same without a `void`: the ban was signed with a device that Alice
/// had removed, as if from before.
#[test]
fn a_void_by_its_device_is_no_link_in_a_knot() {
    let mut h = two_halves();
    let [down, ban, _] = h.here;
    let body = Body::DeviceRemove(DeviceChange {
        device: key(11).public(),
    });
    h.log.write(&h.alice, body, &[down]);
    let view = h.log.view();
    assert_eq!(
        invalid(view.verdict(&ban)),
        Reason::DeviceRevokedConcurrently
    );
    as_without_the_ban(&h);
}

/// A void about the owner, or that names an entry which never counted, does
/// nothing and harms nothing.
#[test]
fn a_void_of_what_never_counted() {
    let (mut log, owner, alice, _bob, carol, head) = community();
    let on_owner = log.ban(&alice, &owner, &[head]);
    let by_carol = log.ban(&carol, &alice, &[on_owner]);
    let void = log.void(&owner, &[on_owner, by_carol], &[by_carol]);
    let view = log.view();
    assert_eq!(view.verdict(&void), Some(Verdict::Valid));
    assert_eq!(invalid(view.verdict(&on_owner)), Reason::OwnerImmune);
    assert_eq!(role_in(&log, &owner), Some(Role::Owner));
    assert_eq!(role_in(&log, &alice), Some(Role::Admin));
}

/// Carol was never more than a member, so making her a moderator takes
/// nothing from her and can't be void. Alice was an admin.
#[test]
fn a_promotion_to_moderator_stays() {
    let (mut log, owner, alice, bob, carol, head) = community();
    let up = log.role(&bob, &carol, Role::Mod, &[head]);
    let down = log.role(&bob, &alice, Role::Mod, &[up]);
    log.void(&owner, &[up, down], &[down]);
    let view = log.view();
    assert_eq!(view.verdict(&up), Some(Verdict::Valid));
    assert!(matches!(
        invalid(view.verdict(&down)),
        Reason::DeclaredVoid(_)
    ));
}

/// A server judges an entry by what its author knew: with the void or
/// without it.
#[test]
fn whoever_hasnt_seen_the_void_is_judged_without_it() {
    let (mut log, owner, _alice, bob, carol, head) = community();
    let ban = log.ban(&bob, &carol, &[head]);
    let void = log.void(&owner, &[ban], &[ban]);
    let view = log.view();
    let name = |log: &mut Log, on| {
        let body = Body::ProfileSet(ProfileSet {
            name: "Carol".into(),
            avatar: None,
        });
        log.write(&carol, body, &[on]);
        log.entries.pop().unwrap()
    };
    let unseen = name(&mut log, ban);
    let seen = name(&mut log, void);
    assert!(!view.counted_when_signed(&unseen), "she was banned then");
    assert!(view.counted_when_signed(&seen));
}

/// What people knew at each point, asked for one after the other as they
/// come, is what somebody has who holds just that. And where nothing else
/// than today's answer is given, there is none.
#[test]
fn what_was_known_then_is_what_somebody_had() {
    let mut said = [0, 0];
    for seed in first_case()..first_case() + cases() / 10 {
        let log = history_with_voids(seed);
        let view = log.view();
        let mut then = Then::new(&view, MOST_JUDGED);
        for e in &log.entries {
            let heads = [e.id()];
            let real = view.as_of(&heads).expect("all there");
            let other = match then.otherwise(&heads) {
                Past::AsNow => None,
                Past::Other(v) => Some(v),
                Past::TooMuch => panic!("{} entries", log.entries.len()),
            };
            said[usize::from(other.is_some())] += 1;
            let state = other.map_or_else(|| view.state_at(&heads), MembershipView::state);
            assert_eq!(state, real.state(), "history {seed}");
            if let Some(other) = other {
                for e in real.entries() {
                    assert_eq!(other.verdict(&e.id()), real.verdict(&e.id()));
                }
            }
        }
    }
    assert!(said.iter().all(|n| *n > 100), "{said:?}");
}

/// Messages can cite any old points in any order, and somebody can tie the
/// membership log so that none of them is a part of the next. That has an
/// end. Points along a line, asked in their order, never come to it.
#[test]
fn asking_what_was_known_then_has_an_end() {
    let (mut log, owner, alice, bob, carol, head) = community();
    let ban = log.ban(&bob, &carol, &[head]);
    let start = log.void(&owner, &[ban], &[ban]);
    let mut line = vec![start];
    for i in 0..600 {
        let on = *line.last().expect("one at least");
        let name = Body::ProfileSet(ProfileSet {
            name: format!("n{i}"),
            avatar: None,
        });
        line.push(log.write(&alice, name, &[on]));
    }
    let end = *line.last().expect("one at least");
    let apart = [
        log.ban(&alice, &carol, &[end]),
        log.ban(&bob, &carol, &[end]),
    ];
    let view = log.view();
    let mut then = Then::new(&view, MOST_JUDGED);
    for at in &line {
        assert!(matches!(then.otherwise(&[*at]), Past::Other(_)));
        // (Other heads, the same past.)
        assert!(matches!(then.otherwise(&[start, *at]), Past::Other(_)));
    }
    let asked = (0..100_000).find(|n| {
        let known = then.otherwise(&[apart[n % 2]]);
        matches!(known, Past::TooMuch)
    });
    let asked = asked.expect("it goes on and on");
    assert!((200..1_000).contains(&asked), "{asked}");
    // And then it stays at that.
    assert!(matches!(then.otherwise(&[start]), Past::TooMuch));
}

/// Somebody can come back with the role they had, and everybody sees why:
/// the owner's word has a line for each entry that it made void, in both
/// lists, and what it made void keeps its own.
#[test]
fn a_void_is_in_the_list_of_what_moderators_did() {
    let (mut log, owner, alice, bob, carol, head) = community();
    let ban = log.ban(&bob, &carol, &[head]);
    let down = log.role(&bob, &alice, Role::Member, &[ban]);
    let up = log.role(&bob, &carol, Role::Mod, &[down]);
    let void = log.void(&owner, &[ban, down], &[up]);
    let view = log.view();
    let done = view.moderation_events();
    let told = view.people_events();
    for (entry, whom) in [(ban, carol.id), (down, alice.id)] {
        let his = done.iter().find(|e| e.id == entry);
        let his = his.expect("what it was about keeps its line");
        assert_eq!((his.by, his.target, his.void), (bob.id, whom, true));
        let line = told.iter().find(|e| (e.id, e.who) == (entry, whom));
        assert!(line.is_some_and(|e| e.void && e.by == bob.id));
        let was = if entry == ban {
            Undone::Ban
        } else {
            Undone::Role(Role::Member)
        };
        let by = bob.id;
        let word = done.iter().find(|e| (e.id, e.target) == (void, whom));
        assert!(word.is_some_and(|e| {
            e.by == owner.id && !e.void && e.action == ModAction::DeclaredVoid { entry, by, was }
        }));
        let word = told.iter().find(|e| (e.id, e.who) == (void, whom));
        assert!(word.is_some_and(|e| {
            e.by == owner.id && !e.void && e.what == Happening::DeclaredVoid { entry, by, was }
        }));
    }
    // Nobody left and came back, by these lines.
    assert!(told.iter().all(|e| e.what != Happening::CameBack));
}

/// The lines leave out the community's servers, which aren't people. Whoever
/// puts somebody on the list of servers mustn't hide that way what the owner
/// cancelled (a stolen device of the owner's can sign both).
#[test]
fn a_void_about_somebody_on_the_server_list_has_a_line() {
    let (mut log, owner, _alice, bob, carol, head) = community();
    let ban = log.ban(&bob, &carol, &[head]);
    let void = log.void(&owner, &[ban], &[ban]);
    let servers = vec![carol.id];
    log.write(&owner, Body::ServerList(ServerList { servers }), &[void]);
    let view = log.view();
    assert_eq!(view.state().servers, [carol.id]);
    let told = view.people_events();
    let lines: Vec<(EntryId, bool)> = told
        .iter()
        .filter(|e| e.who == carol.id)
        .map(|e| (e.id, e.void))
        .collect();
    assert_eq!(lines, [(ban, true), (void, false)]);
}

/// A stolen device of the owner's can sign a `void` with any date. Its lines
/// stand no earlier than what it cancelled.
#[test]
fn a_void_isnt_shown_before_what_it_cancelled() {
    let (mut log, owner, _alice, bob, carol, head) = community();
    let ban = log.ban(&bob, &carol, &[head]);
    let body = Body::Void(pooch_wire::body::Void { entries: vec![ban] });
    let void = log.write_ts(&owner.key, owner.id, body, &[ban], 1);
    let view = log.view();
    let when = view.entries()[view.graph().idx(&ban).unwrap()].entry().ts;
    assert!(when > 1);
    let listed = view.moderation_events();
    assert_eq!(listed.iter().find(|e| e.id == void).unwrap().ts, when);
    let told = view.people_events();
    assert_eq!(told.iter().find(|e| e.id == void).unwrap().ts, when);
}

/// Bob makes Dora an ordinary member, as she is where he knows of. Kim had
/// made her a moderator meanwhile, and of two roles given at once the lower
/// one stands. His entry took nothing away from anybody by what he knew, so
/// it stays, whatever a `void` says. The owner gives her the role again.
#[test]
fn a_void_doesnt_reach_a_role_set_that_crossed_a_promotion() {
    let (mut log, owner, kim, bob, dora, head) = community();
    let up = log.role(&owner, &bob, Role::Admin, &[head]);
    let down = log.role(&bob, &dora, Role::Member, &[up]);
    let promoted = log.role(&kim, &dora, Role::Mod, &[up]);
    assert_eq!(role_in(&log, &dora), Some(Role::Member));
    let void = log.void(&owner, &[down], &[down, promoted]);
    let view = log.view();
    assert_eq!(view.verdict(&void), Some(Verdict::Valid));
    assert_eq!(view.verdict(&down), Some(Verdict::Valid), "it stays");
    assert_eq!(role_in(&log, &dora), Some(Role::Member));
    let done = view.moderation_events();
    assert!(done.iter().all(|e| e.id != void), "it did nothing");
    log.role(&owner, &dora, Role::Mod, &[void]);
    assert_eq!(role_in(&log, &dora), Some(Role::Mod));
}

/// Two say the same: that has one line. One that doesn't count has none, and
/// neither has what it lists a mark.
#[test]
fn only_a_void_that_did_something_has_a_line() {
    let (mut log, owner, _alice, bob, carol, head) = community();
    let ban = log.ban(&bob, &carol, &[head]);
    let by_bob = log.void(&bob, &[ban], &[ban]);
    let done = log.view().moderation_events();
    assert!(done.iter().all(|e| e.id != by_bob && !e.void));
    log.void(&owner, &[ban], &[ban]);
    log.void(&owner, &[ban], &[ban]);
    let view = log.view();
    let done = view.moderation_events();
    let words = done
        .iter()
        .filter(|e| matches!(e.action, ModAction::DeclaredVoid { .. }));
    assert_eq!(words.count(), 1);
}

/// Somebody who comes back can have kept a ban from before. Nothing attacks
/// it any more, so it would count when it comes in later, and nobody could
/// have seen it before the `void`. Whoever takes the role away and gives it
/// again right after the `void` is safe from that: the first has seen
/// everything, so what is brought later crosses it.
#[test]
fn what_was_held_back_falls() {
    for careful in [false, true] {
        let (mut log, owner, alice, bob, carol, head) = community();
        let den = log.channel(&alice, "den", &[head]);
        let ban = log.ban(&bob, &alice, &[head]);
        let mut on = log.void(&owner, &[ban], &[den, ban]);
        if careful {
            on = log.role(&owner, &alice, Role::Member, &[on]);
            on = log.role(&owner, &alice, Role::Admin, &[on]);
        }
        let held_back = log.ban(&alice, &carol, &[head]);
        let view = log.view();
        assert_eq!(view.verdict(&on), Some(Verdict::Valid));
        assert_eq!(view.verdict(&den), Some(Verdict::Valid), "her work stays");
        let counts = view.verdict(&held_back) == Some(Verdict::Valid);
        assert_eq!(counts, !careful);
        assert_eq!(role_in(&log, &alice), Some(Role::Admin));
        assert_eq!(role_in(&log, &carol).is_some(), careful);
    }
}

/// An app hears why before it signs, and not only that it wouldn't count.
#[test]
fn check_new_knows_what_cant_be_void() {
    let (mut log, owner, alice, bob, carol, head) = community();
    let up = log.role(&owner, &carol, Role::Admin, &[head]);
    let ban = log.ban(&bob, &alice, &[up]);
    let view = log.view();
    let ask = |who: &Who, entries: Vec<EntryId>| {
        view.check_new(&who.id, &who.key.public(), &Body::Void(Void { entries }))
    };
    let not_here = Hash([7; 32]);
    assert_eq!(ask(&owner, vec![ban]), Ok(()));
    assert_eq!(ask(&owner, vec![up]), Err(Reason::NotVoidable(up)));
    let both = ask(&owner, vec![ban, not_here]);
    assert_eq!(both, Err(Reason::NotVoidable(not_here)));
    assert_eq!(ask(&bob, vec![ban]), Err(Reason::InsufficientRank));
}

/// Random histories with voids, by the owner and by others: the same answer
/// as the slow way, in any order and however they come in, and to a server
/// about what somebody knew.
#[test]
fn random_histories_with_voids_say_the_same_in_any_order() {
    let (mut seen, mut said) = (Tally::default(), [0, 0]);
    for seed in first_case()..first_case() + cases() {
        let log = history_with_voids(seed);
        compare(&log, seed, &mut Dice::new(seed + 7), &mut seen);
        compare_known(&log, seed, &mut said);
    }
    for what in ["DeclaredVoid", "NotVoidable", "Contested", "Overruled"] {
        assert!(seen.often(what) >= 20, "{what}: {:?}", seen.0);
    }
    assert!(said.iter().all(|n| *n > 100), "{said:?}");
}
