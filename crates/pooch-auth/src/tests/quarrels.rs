//! People of one rank who put each other out, when one of them ties
//! the bans into a circle with other entries. The bans have to wait for the
//! owner like plain mutual bans, and nobody else may be drawn into it.

use std::collections::BTreeSet;

use proptest::prelude::*;

use super::before::Before;
use super::before::permissions::{LabelPolicy, Labelling, Policy, run};
use super::props::shuffled;
use super::*;

/// The owner, three admins, a moderator and a member.
struct Six {
    log: Log,
    owner: Who,
    ann: Who,
    bob: Who,
    eve: Who,
    mia: Who,
    max: Who,
    head: EntryId,
}

fn six() -> Six {
    let (mut log, owner, ann, bob, max, head) = community();
    let eve = log.identity(40, &[head]);
    let a = log.add(&owner, &eve, &[eve.id]);
    let a = log.role(&owner, &eve, Role::Admin, &[a]);
    let mia = log.identity(41, &[a]);
    let a = log.add(&owner, &mia, &[mia.id]);
    let head = log.role(&owner, &mia, Role::Mod, &[a]);
    Six {
        log,
        owner,
        ann,
        bob,
        eve,
        mia,
        max,
        head,
    }
}

/// Exactly these wait for the owner, as `(by, target)`, each once, and all
/// of them are ordinary members meanwhile.
fn assert_waiting(s: &Six, who: &[(&Who, &Who)], what: &str) {
    let st = s.log.view().state();
    let mut is: Vec<_> = st.pending.iter().map(|p| (p.by, p.target)).collect();
    let mut want: Vec<_> = who.iter().map(|(a, b)| (a.id, b.id)).collect();
    is.sort();
    want.sort();
    assert_eq!(is, want, "{what}");
    for (_, target) in who {
        assert_eq!(st.role(&target.id), Some(Role::Member), "{what}");
    }
}

/// Ann bans Bob. Bob signs something else, and on top of it a ban of Ann, as
/// if he hadn't heard.
#[test]
fn a_circle_of_equals_waits_for_the_owner() {
    for way in [
        "remove somebody",
        "a channel",
        "demote, then ban",
        "two steps",
    ] {
        let mut s = six();
        let hers = s.log.ban(&s.ann, &s.bob, &[s.head]);
        let first = match way {
            "a channel" => s.log.channel(&s.bob, "x", &[s.head]),
            "demote, then ban" => s.log.role(&s.bob, &s.ann, Role::Member, &[s.head]),
            _ => s.log.remove(&s.bob, &s.max, &[s.head]),
        };
        let mut last = first;
        if way == "two steps" {
            last = s.log.channel(&s.bob, "y", &[last]);
        }
        let his = s.log.ban(&s.bob, &s.ann, &[last]);
        let view = s.log.view();
        assert_eq!(view.verdict(&hers), Some(Verdict::Contested), "{way}");
        let st = view.state();
        assert!(st.is_member(&s.max.id), "{way}: no part of it");
        if way == "demote, then ban" {
            // Exactly what a plain demotion against a ban does.
            assert_waiting(&s, &[(&s.ann, &s.bob)], way);
            assert_eq!(st.role(&s.ann.id), Some(Role::Member));
            continue;
        }
        assert_eq!(view.verdict(&his), Some(Verdict::Contested), "{way}");
        assert!(!view.is_effective(&first), "{way}");
        assert_waiting(&s, &[(&s.ann, &s.bob), (&s.bob, &s.ann)], way);

        // The owner decides about each, as with any mutual ban.
        let out = s.log.ban(&s.owner, &s.bob, &[hers, his]);
        let stays = s.log.unban(&s.owner, &s.ann, &[out]);
        // More of the same from Bob, as if he still hadn't heard.
        let again = s.log.remove(&s.bob, &s.max, &[s.head, his]);
        s.log.ban(&s.bob, &s.ann, &[again]);
        let view = s.log.view();
        assert_eq!(view.verdict(&stays), Some(Verdict::Valid), "{way}");
        let st = view.state();
        assert!(st.is_banned(&s.bob.id), "{way}");
        assert!(st.is_member(&s.ann.id) && st.is_member(&s.max.id), "{way}");
        assert_waiting(&s, &[], way);
    }
}

/// Whoever did nothing to Bob can't be held by him, whatever he ties in.
#[test]
fn nobody_else_is_drawn_into_a_quarrel() {
    let mut s = six();
    s.log.ban(&s.ann, &s.bob, &[s.head]);
    let eves = s.log.channel(&s.eve, "hers", &[s.head]);
    let one = s.log.ban(&s.bob, &s.eve, &[s.head]);
    let two = s.log.ban(&s.bob, &s.mia, &[one]);
    s.log.ban(&s.bob, &s.ann, &[two, eves]);
    assert_waiting(&s, &[(&s.ann, &s.bob), (&s.bob, &s.ann)], "drawn in");
    let view = s.log.view();
    assert_eq!(view.verdict(&eves), Some(Verdict::Valid));
    let st = view.state();
    assert_eq!(st.role(&s.eve.id), Some(Role::Admin));
    assert_eq!(st.role(&s.mia.id), Some(Role::Mod));
}

/// A circle that runs through an entry of the owner's, made on top of
/// something that Bob had said before.
#[test]
fn an_entry_of_the_owner_in_the_circle_changes_nothing() {
    for first_is_a_ban in [false, true] {
        let mut s = six();
        s.log.ban(&s.ann, &s.bob, &[s.head]);
        let first = if first_is_a_ban {
            s.log.ban(&s.bob, &s.ann, &[s.head])
        } else {
            s.log.channel(&s.bob, "x", &[s.head])
        };
        let owners = s.log.channel(&s.owner, "ours", &[first]);
        s.log.ban(&s.bob, &s.ann, &[owners]);
        let what = format!("{first_is_a_ban}");
        assert_waiting(&s, &[(&s.ann, &s.bob), (&s.bob, &s.ann)], &what);
        let view = s.log.view();
        assert_eq!(view.verdict(&owners), Some(Verdict::Valid), "{what}");
    }
}

/// Rank first: a moderator, or an admin who isn't one any more, can't have
/// an admin held.
#[test]
fn a_lower_rank_cant_have_a_higher_one_held() {
    let mut s = six();
    let ban = s.log.ban(&s.ann, &s.mia, &[s.head]);
    let first = s.log.remove(&s.mia, &s.max, &[s.head]);
    let own = s.log.role(&s.mia, &s.mia, Role::Admin, &[first]);
    s.log.ban(&s.mia, &s.ann, &[own]);
    assert_eq!(s.log.view().verdict(&ban), Some(Verdict::Valid));
    assert_waiting(&s, &[], "a moderator");
    assert_eq!(s.log.view().state().role(&s.ann.id), Some(Role::Admin));

    let mut s = six();
    let down = s.log.role(&s.owner, &s.bob, Role::Mod, &[s.head]);
    let ban = s.log.ban(&s.ann, &s.bob, &[down]);
    let first = s.log.remove(&s.bob, &s.max, &[down]);
    let own = s.log.role(&s.bob, &s.bob, Role::Admin, &[first]);
    s.log.ban(&s.bob, &s.ann, &[own]);
    let view = s.log.view();
    assert_eq!(view.verdict(&ban), Some(Verdict::Valid), "was an admin");
    assert_waiting(&s, &[], "was an admin");
    assert_eq!(view.state().role(&s.ann.id), Some(Role::Admin));
}

/// The owner is asked once about each person, however often Bob signs it.
#[test]
fn signing_it_a_hundred_times_asks_the_owner_once() {
    for circle in [false, true] {
        let mut s = six();
        let hers = s.log.ban(&s.ann, &s.bob, &[s.head]);
        let mut tops = vec![hers];
        for n in 0..100 {
            let on = if circle {
                s.log.channel(&s.bob, &format!("x{n}"), &[s.head])
            } else {
                s.head
            };
            // One removal among the bans: what he wants most counts.
            tops.push(if n == 50 {
                s.log.remove(&s.bob, &s.ann, &[on])
            } else {
                s.log.ban(&s.bob, &s.ann, &[on])
            });
        }
        let what = format!("circle: {circle}");
        assert_waiting(&s, &[(&s.ann, &s.bob), (&s.bob, &s.ann)], &what);
        assert!(s.log.view().state().pending.iter().all(|p| !p.remove));
        s.log.unban(&s.owner, &s.ann, &tops);
        assert_waiting(&s, &[(&s.ann, &s.bob)], &what);
    }
}

/// Two who work together: Eve bans Bob for show, so that Bob is put on hold
/// for that, and Ann's ban, made on top of one of Bob's, falls instead.
#[test]
fn a_friend_who_pretends_to_quarrel_doesnt_get_a_real_ban_dropped() {
    let mut s = six();
    s.log.ban(&s.eve, &s.bob, &[s.head]);
    let known = s.log.ban(&s.bob, &s.eve, &[s.head]);
    let real = s.log.ban(&s.ann, &s.bob, &[known]);
    let other = s.log.ban(&s.bob, &s.eve, &[s.head]);
    s.log.ban(&s.bob, &s.ann, &[s.head]);
    let view = s.log.view();
    assert!(view.is_effective(&real), "{:?}", view.verdict(&real));
    assert!(view.state().role(&s.bob.id) <= Some(Role::Member));
    assert!(s.log.entries.iter().any(|e| e.id() == other));
}

/// Ann is in because the server let her in. Bob, banned by her, bans the
/// server as if that had been before: then she had never been a member, and
/// her ban wouldn't count.
///
/// **The second half is a gap**, and none of circles: if she hasn't banned
/// him, a backdated ban of the server puts out everybody whom it let in
/// since, and Bob stays an admin. That is the rule of strong removal (spike
/// 1) with an admin who is up to no good.
///
/// (The "server" here is an admin who let people in, and isn't on the server
/// list. One that is can't be banned by Bob: see `server_rights.rs`.)
#[test]
fn a_backdated_ban_of_whoever_let_ann_in_doesnt_help_bob() {
    for banned in [true, false] {
        let (mut log, owner) = Log::new();
        let g = log.genesis();
        let server = log.identity(9, &[g]);
        let a = log.add(&owner, &server, &[server.id]);
        let a = log.role(&owner, &server, Role::Admin, &[a]);
        let bob = log.identity(20, &[a]);
        let a = log.add(&server, &bob, &[bob.id]);
        let old = log.role(&owner, &bob, Role::Admin, &[a]);
        let ann = log.identity(10, &[old]);
        let a = log.add(&server, &ann, &[ann.id]);
        let now = log.role(&owner, &ann, Role::Admin, &[a]);
        if banned {
            log.ban(&ann, &bob, &[now]);
        }
        log.ban(&bob, &server, &[old]);
        let st = log.view().state();
        let role = |w: &Who| st.role(&w.id);
        let (keeps, out) = if banned { (&ann, &bob) } else { (&bob, &ann) };
        assert_eq!((role(keeps), role(out)), (Some(Role::Admin), None));
        assert_eq!(role(&server).is_some(), banned);
    }
}

/// Bans of each other, all as if from the same moment, and as many as the
/// limits let through. Everybody has to work them out again with every new
/// membership entry, so it has to be quick.
#[test]
fn five_hundred_bans_on_each_side_are_quickly_worked_out() {
    let mut s = six();
    for _ in 0..500 {
        s.log.ban(&s.ann, &s.bob, &[s.head]);
        s.log.ban(&s.bob, &s.ann, &[s.head]);
    }
    let start = std::time::Instant::now();
    let view = s.log.view();
    let took = start.elapsed();
    println!("500 bans on each side: {took:?}");
    assert_eq!(view.state().pending.len(), 2, "the owner decides");
    assert!(took < std::time::Duration::from_secs(3), "{took:?}");
}

/// Eve bans Bob, both quarrel with Ann as well, and the owner bans Ann. That
/// settles what Ann did, and Eve's ban of Bob has to stand. (Found at random:
/// it fell when nothing in the circle was decided by rank first.) The owner
/// hasn't seen anything of Ann's, or it would count.
#[test]
fn the_owners_ban_of_one_leaves_the_others_ban_standing() {
    for on in [[0, 1], [0, 2], [1, 2]] {
        let mut s = six();
        let at = [s.head];
        s.log.ban(&s.ann, &s.eve, &at);
        let real = s.log.ban(&s.eve, &s.bob, &at);
        s.log.remove(&s.ann, &s.bob, &at);
        let eves = s.log.ban(&s.eve, &s.ann, &at);
        let bobs = s.log.ban(&s.bob, &s.ann, &at);
        s.log.ban(&s.ann, &s.bob, &at);
        let on = on.map(|i| [real, bobs, eves][i]);
        s.log.ban(&s.owner, &s.ann, &on);
        let view = s.log.view();
        assert!(view.state().is_banned(&s.ann.id));
        assert!(view.is_effective(&real), "{:?}", view.verdict(&real));
        assert!(view.state().role(&s.bob.id) < Some(Role::Admin));
    }
}

/// Ann makes herself a moderator, and beside that she bans Eve, which is
/// void then. Eve has seen both and bans Bob. Now Bob bans Ann as if none of
/// it had happened. Whether that takes Ann's demotion away or not, her ban of
/// Eve is void, so nothing is wrong with Eve's ban of Bob. (Found at random.)
#[test]
fn what_is_void_either_way_ties_no_circle() {
    let mut s = six();
    let down = s.log.role(&s.ann, &s.ann, Role::Mod, &[s.head]);
    let beside = s.log.ban(&s.ann, &s.eve, &[s.head]);
    let mut on = vec![down, beside];
    on.sort();
    let real = s.log.ban(&s.eve, &s.bob, &on);
    let late = s.log.ban(&s.bob, &s.ann, &[s.head]);
    let view = s.log.view();
    let st = view.state();
    assert_eq!(view.verdict(&real), Some(Verdict::Valid));
    assert!(st.is_banned(&s.bob.id));
    assert_eq!(st.role(&s.eve.id), Some(Role::Admin));
    assert_eq!(st.role(&s.ann.id), Some(Role::Mod), "as she wanted");
    assert!(!view.is_effective(&beside) && !view.is_effective(&late));
    assert_waiting(&s, &[], "nobody has to decide");
}

/// Who acts, on whom, and which of the entries before it is built on.
type Step = (usize, usize, u8, Vec<u8>);

fn steps() -> impl Strategy<Value = Vec<Step>> {
    let on = proptest::collection::vec(any::<u8>(), 0..3);
    proptest::collection::vec((0..5usize, 0..5usize, 0..6u8, on), 2..14)
}

/// Three admins, a moderator and the owner, each step on top of anything:
/// far more circles than an ordinary history has. `door`: without what no
/// honest server takes.
fn tangle(steps: &[Step], door: bool) -> Six {
    let mut s = six();
    let mut ids = vec![s.head];
    for (n, (a, t, act, on)) in steps.iter().enumerate() {
        let people = [&s.ann, &s.bob, &s.eve, &s.mia, &s.owner];
        let (by, whom) = (people[*a], people[*t]);
        let mut on: Vec<EntryId> = on.iter().map(|i| ids[*i as usize % ids.len()]).collect();
        if on.is_empty() {
            on.push(s.head);
        }
        on.sort();
        on.dedup();
        let id = match act {
            0..=2 => s.log.ban(by, whom, &on),
            3 => s.log.remove(by, whom, &on),
            4 => s.log.role(by, whom, Role::Mod, &on),
            _ => s.log.channel(by, &format!("c{n}"), &on),
        };
        let last = s.log.entries.last().expect("just written");
        if door && !s.log.view().counted_when_signed(last) {
            s.log.entries.pop();
        } else {
            ids.push(id);
        }
    }
    s
}

fn cases() -> ProptestConfig {
    let n = std::env::var("PROPTEST_CASES").ok();
    let n = n.and_then(|v| v.parse::<u32>().ok()).unwrap_or(48);
    ProptestConfig {
        cases: 8 * n,
        ..ProptestConfig::default()
    }
}

proptest! {
    #![proptest_config(cases())]

    #[test]
    fn a_tangle_comes_out_the_same_in_any_order(
        steps in steps(),
        prio in proptest::collection::vec(any::<u32>(), 1..64),
    ) {
        let s = tangle(&steps, false);
        let (a, b) = (s.log.view(), MembershipView::build(shuffled(&s.log.entries, &prio)));
        let b = b.expect("builds");
        for e in &s.log.entries {
            prop_assert_eq!(a.verdict(&e.id()), b.verdict(&e.id()));
        }
        prop_assert_eq!(a.state(), b.state());
    }

    /// Whoever is held was put out by an equal, and is in a quarrel: they
    /// did it to somebody as well, and so on back to them. And the owner is
    /// asked once per pair.
    #[test]
    fn only_equals_who_put_each_other_out_are_held(steps in steps()) {
        let s = tangle(&steps, false);
        let view = s.log.view();
        let mut held = Vec::new();
        for e in &s.log.entries {
            if view.verdict(&e.id()) == Some(Verdict::Contested) {
                let f = view.facts(&e.id()).expect("counts");
                let whom = f.removal_of.expect("only what puts somebody out is held");
                prop_assert!(f.author != view.owner() && whom != view.owner());
                let at = view.state_at(&e.entry().parents);
                prop_assert!(at.role(&f.author) >= at.role(&whom));
                held.push((f.author, whom, f.rank));
            }
        }
        for (by, whom, rank) in &held {
            let mut seen = vec![*whom];
            let mut i = 0;
            while i < seen.len() {
                let next = held.iter().filter(|(b, _, r)| *b == seen[i] && r == rank);
                let next: Vec<_> = next.map(|(_, w, _)| *w).collect();
                seen.extend(next.into_iter().filter(|w| !seen.contains(w)).collect::<Vec<_>>());
                i += 1;
            }
            prop_assert!(seen.contains(by), "held, and no part of a quarrel");
        }
        let st = view.state();
        let mut pairs: Vec<_> = st.pending.iter().map(|p| (p.by, p.target)).collect();
        pairs.sort();
        pairs.dedup();
        prop_assert_eq!(pairs.len(), st.pending.len());
    }

    /// Nobody gets rid of an admin's ban by tying it into a circle, also not
    /// with friends of the same rank: if one falls that way, whoever it was
    /// about is no admin any more all the same.
    #[test]
    fn a_ban_that_falls_in_a_circle_leaves_no_admin(steps in steps()) {
        let s = tangle(&steps, true);
        let view = s.log.view();
        let st = view.state();
        for e in &s.log.entries {
            let whom = match Body::decode(e.entry().kind, &e.entry().body) {
                Ok(Body::Ban(b)) => b.target,
                Ok(Body::MemberRemove(b)) => b.target,
                _ => continue,
            };
            let by = e.author_identity();
            let fell = view.verdict(&e.id()) == Some(Verdict::Invalid(Reason::AuthorityCycle));
            let was = view.as_of(&e.entry().parents).expect("all there").state().role(&by);
            if fell && was == Some(Role::Admin) && st.role(&by) == was {
                prop_assert!(st.role(&whom) < Some(Role::Admin), "{:?} is still an admin", whom);
            }
        }
    }

    /// The case it is all about: Zoe bans Bob, and whatever Bob signs as if he hadn't
    /// heard of it, he isn't an admin afterwards. Zoe is one because Eve let
    /// her in, and Bob can also pretend not to know that.
    #[test]
    fn whatever_bob_signs_he_is_out_or_waits(
        steps in proptest::collection::vec(
            (0..5usize, 0..6u8, proptest::collection::vec(any::<u8>(), 0..3)),
            1..12,
        ),
        by_zoe in any::<bool>(),
    ) {
        let mut s = six();
        let zoe = s.log.identity(42, &[s.head]);
        let a = s.log.add(&s.eve, &zoe, &[zoe.id]);
        let now = s.log.role(&s.eve, &zoe, Role::Admin, &[a]);
        let real = s.log.ban(if by_zoe { &zoe } else { &s.ann }, &s.bob, &[now]);
        let mut ids = vec![s.head, a, now];
        for (n, (t, act, on)) in steps.iter().enumerate() {
            let whom = [&s.ann, &s.eve, &s.mia, &s.bob, &zoe][*t];
            let mut on: Vec<EntryId> = on.iter().map(|i| ids[*i as usize % ids.len()]).collect();
            on.push(s.head);
            on.sort();
            on.dedup();
            ids.push(match act {
                0..=2 => s.log.ban(&s.bob, whom, &on),
                3 => s.log.remove(&s.bob, whom, &on),
                4 => s.log.role(&s.bob, whom, Role::Admin, &on),
                _ => s.log.channel(&s.bob, &format!("c{n}"), &on),
            });
        }
        let view = s.log.view();
        prop_assert!(view.is_effective(&real), "{:?}", view.verdict(&real));
        let st = view.state();
        prop_assert!(st.role(&s.bob.id) <= Some(Role::Member));
        prop_assert_eq!(st.role(&s.eve.id), Some(Role::Admin));
        prop_assert_eq!(st.role(&s.mia.id), Some(Role::Mod));
    }
}

/// The rules as they were, but for the circles: every entry waits for all
/// that came before it. Notes whether there was a circle to loosen.
struct WaitsForAll<'a> {
    rules: Policy<'a>,
    loosened: std::cell::Cell<bool>,
}

impl LabelPolicy for WaitsForAll<'_> {
    type Facts = Facts;
    type Reason = Reason;

    fn relevant(&self, node: usize) -> bool {
        self.rules.relevant(node)
    }
    fn check(&self, node: usize, st: &Labelling<Facts, Reason>) -> Result<Facts, Reason> {
        self.rules.check(node, st)
    }
    fn candidates(&self, node: usize) -> Vec<usize> {
        self.rules.candidates(node)
    }
    fn attacks(&self, a: usize, fa: &Facts, t: usize, ft: &Facts) -> Option<Reason> {
        self.rules.attacks(a, fa, t, ft)
    }
    fn might_attack(&self, a: usize, t: usize, ft: &Facts) -> bool {
        self.rules.might_attack(a, t, ft)
    }
    fn seniority(&self, node: usize, facts: Option<&Facts>) -> u8 {
        self.loosened.set(true);
        self.rules.seniority(node, facts)
    }
    fn cycle_reason(&self) -> Reason {
        self.rules.cycle_reason()
    }
    fn void_either_way(
        &self,
        e: usize,
        circle: &BTreeSet<usize>,
        st: &Labelling<Facts, Reason>,
    ) -> bool {
        let sure = self.rules.void_either_way(e, circle, st);
        self.loosened.set(self.loosened.get() || sure);
        sure
    }
}

proptest! {
    #![proptest_config(cases())]

    /// Not waiting for what can't matter changes no answer, except that
    /// there are fewer circles.
    #[test]
    fn without_a_circle_nothing_has_changed(steps in steps()) {
        let s = tangle(&steps, false);
        let view = s.log.view();
        let entries = view.entries();
        let before = Before::build(entries);
        let input = before.input(entries);
        let old = WaitsForAll {
            rules: Policy::new(&input),
            loosened: false.into(),
        };
        let was = run(&before.graph, &old);
        if !old.loosened.get() {
            for (n, e) in entries.iter().enumerate() {
                let is = view.resolution().labels[n].as_ref();
                prop_assert_eq!(was.label(n), is, "{:?}", e.entry().kind);
                prop_assert_eq!(was.facts(n), view.facts(&e.id()));
            }
        }
    }
}
