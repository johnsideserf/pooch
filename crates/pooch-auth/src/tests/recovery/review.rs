//! What the two security reviews of spike 17 found in the rules. The tests
//! called `f<n>_` (first review) and `r<n>_` (second) were written before
//! the fix and failed.

use super::*;

/// Finding 1a: a demoted admin takes back the promotion that their demotion
/// rests on.
#[test]
fn f1_a_recovery_doesnt_lift_the_persons_own_demotion() {
    let (mut log, _owner, alice, _bob, carol, head) = community();
    let g = log.role(&alice, &carol, Role::Admin, &[head]);
    let d = log.role(&carol, &alice, Role::Member, &[g]);
    alices(&mut log, &alice, &[d]);
    let state = log.view().state();
    assert_eq!(state.role(&alice.id), Some(Role::Member));
    assert_eq!(state.role(&carol.id), Some(Role::Admin));
}

/// Finding 1b: the same with a ban.
#[test]
fn f1_a_recovery_doesnt_lift_the_persons_own_ban() {
    let (mut log, _owner, alice, _bob, carol, head) = community();
    let g = log.role(&alice, &carol, Role::Admin, &[head]);
    let d = log.ban(&carol, &alice, &[g]);
    alices(&mut log, &alice, &[d]);
    assert!(log.view().state().is_banned(&alice.id));
}

/// Finding 1c, and the same with a recovery that hides the demotion.
#[test]
fn f1_somebody_without_power_undoes_nothing_with_a_recovery() {
    for hides in [false, true] {
        let (mut log, owner, alice, _bob, carol, head) = community();
        let b = log.ban(&alice, &carol, &[head]);
        let ch = log.channel(&alice, "news", &[b]);
        let d = log.role(&owner, &alice, Role::Member, &[ch]);
        alices(&mut log, &alice, &[if hides { ch } else { d }]);
        let state = log.view().state();
        assert!(state.is_banned(&carol.id), "hides: {hides}");
        assert!(state.channels.contains_key(&ch), "hides: {hides}");
        assert_eq!(state.role(&alice.id), Some(Role::Member));
    }
}

/// Finding 9: somebody with an old, used code (and a server that lets it
/// through) voids nothing of what the rightful person did since.
#[test]
fn f9_a_forged_recovery_voids_nothing_the_real_one_brought() {
    let (mut log, owner, _alice, _bob, carol, head) = community();
    let recover_as = |log: &mut Log, code: SigningKey, next: u8, device: u8, seen: &[EntryId]| {
        recover(log, &owner, code, &key(next), &[&key(device)], seen)
    };
    let r1 = recover_as(&mut log, key(FOUNDER_CODE), 201, 50, &[head]);
    let new = with(&owner, 50);
    let b = log.ban(&new, &carol, &[r1]);
    // A device added since is as good as one that was named.
    let add = add_device(&mut log, &new, 52, &[b]);
    let ch = log.channel(&with(&owner, 52), "since", &[add]);
    let r2 = recover_as(&mut log, key(FOUNDER_CODE), 202, 60, &[head]);
    let there = |log: &Log| {
        let view = log.view();
        // A message from the new device has nothing against it either.
        let device = key(52).public();
        let says = view.check_content(&owner.id, &device, &[ch], &ch);
        assert_eq!(says.verdict, ContentVerdict::Valid);
        view.is_effective(&b) && view.is_effective(&ch)
    };
    assert!(there(&log), "the forged one voids it");
    recover_as(&mut log, key(201), 203, 51, &[ch, r2]);
    assert!(there(&log), "and recovering again doesn't help");
    let view = log.view();
    let devices: Vec<_> = view.devices_of(&owner.id).iter().map(|d| d.0).collect();
    assert_eq!(devices, [key(51).public()]);
}

/// Finding 6 of the second review: what the server does for one proof. A
/// stolen phone adds `n` devices and signs `n` small things, and each of
/// those devices removes the phone.
fn work_for_a_proof(n: u32) -> std::time::Duration {
    let (mut log, _owner, alice, _bob, _carol, head) = community();
    let device = |i: u32| {
        let mut seed = [77; 32];
        seed[..4].copy_from_slice(&i.to_le_bytes());
        SigningKey::from_seed(seed)
    };
    let mut at = add_device(&mut log, &alice, 11, &[head]);
    let phone = with(&alice, 11);
    for i in 0..n {
        let device = device(i).public();
        at = log.write(&phone, Body::DeviceAdd(DeviceChange { device }), &[at]);
    }
    for i in 0..n {
        log.channel(&phone, &format!("x{i}"), &[at]);
    }
    for i in 0..n {
        let (key, id) = (device(i), alice.id);
        remove_device(&mut log, &Who { key, id }, 11, &[at]);
    }
    let view = log.view();
    let took = (0..5).map(|_| {
        let start = std::time::Instant::now();
        std::hint::black_box(view.recovery_must_see(&alice.id, &[]));
        start.elapsed()
    });
    took.min().expect("five times")
}

#[test]
fn r6_the_work_for_a_proof_grows_no_faster_than_the_persons_entries() {
    let (small, large) = (work_for_a_proof(300), work_for_a_proof(1200));
    println!("300: {small:?}, 1200: {large:?}");
    // Four times as much; what grows with the square takes 16 times. (By now
    // it is so little that the first can be all in the processor's cache.)
    let small = small.max(std::time::Duration::from_micros(500));
    assert!(large < small * 9, "{small:?}, then {large:?}");
}

/// Alice's recovery for a new device (50).
fn alices(log: &mut Log, alice: &Who, seen: &[EntryId]) -> EntryId {
    recover(log, alice, code_of(10), &key(201), &[&key(50)], seen)
}

fn remove_device(log: &mut Log, by: &Who, device: u8, seen: &[EntryId]) -> EntryId {
    let device = key(device).public();
    log.write(by, Body::DeviceRemove(DeviceChange { device }), seen)
}

/// Whoever keeps order sees that somebody used a code.
#[test]
fn the_moderation_log_says_that_a_code_was_used() {
    let (mut log, _owner, alice, _bob, _carol, head) = community();
    let r = alices(&mut log, &alice, &[head]);
    let events = log.view().moderation_events();
    let used = events
        .iter()
        .filter(|e| e.action == crate::ModAction::Recovered)
        .map(|e| (e.id, e.by));
    assert_eq!(used.collect::<Vec<_>>(), [(r, alice.id)]);
}

/// What was decided about the person is cited first, however much else there
/// is that nobody has tied together.
#[test]
fn what_was_decided_about_the_person_is_cited_first() {
    let (mut log, owner, alice, _bob, _carol, head) = community();
    let down = log.role(&owner, &alice, Role::Member, &[head]);
    for n in 0..70 {
        log.channel(&owner, &format!("c{n}"), &[head]);
    }
    let cite = log.view().recovery_may_see(&alice.id, 64);
    assert_eq!(cite.len(), 64);
    assert!(cite.contains(&down));
}

/// Second review, note 10: Alice's ban is void because somebody of higher
/// rank demoted her at the same time. That can fall, so it is cited too;
/// what an old device slipped in isn't.
#[test]
fn what_is_void_for_another_reason_than_its_device_is_cited() {
    let (mut log, owner, alice, _bob, carol, head) = community();
    log.role(&owner, &alice, Role::Member, &[head]);
    let ban = log.ban(&alice, &carol, &[head]);
    let junk = log.ban(&with(&alice, 99), &carol, &[head]);
    let view = log.view();
    assert!(!view.is_effective(&ban) && !view.is_effective(&junk));
    let must = view.recovery_must_see(&alice.id, &[]);
    assert!(must.contains(&ban) && !must.contains(&junk));
}

/// A thief with a device of Alice's demotes her as if from before her work,
/// so that it doesn't count for now, and then removes the device she did it
/// with. If the removal didn't have to have seen that work, it would be void
/// for good, also once the demotion counts for nothing.
#[test]
fn a_removal_may_not_leave_out_what_is_void_for_now() {
    let (mut log, _owner, alice, _bob, carol, head) = community();
    let start = add_device(&mut log, &alice, 11, &[head]);
    let ban = log.ban(&alice, &carol, &[start]);
    let phone = with(&alice, 11);
    let down = log.role(&phone, &alice, Role::Member, &[start]);
    // This never counts, whatever becomes of the rest: the device wasn't hers.
    let junk = log.ban(&with(&alice, 99), &carol, &[start]);
    let view = log.view();
    assert!(!view.is_effective(&ban) && !view.is_effective(&junk));
    let mut voids = |device: u8, seen: &[EntryId]| {
        let e = remove_device(&mut log, &phone, device, seen);
        let at = log.entries.iter().position(|x| x.id() == e).expect("there");
        view.voided_by_removal(&log.entries.remove(at))
    };
    assert_eq!(voids(10, &[down]), [ban]);
    assert_eq!(voids(99, &[down]), []);
    // An honest app has seen it, as it is in the server's log.
    let mut both = [ban, down];
    both.sort();
    assert_eq!(voids(10, &both), []);
}

/// First review, finding 4, and spike 15's gap: what a removal would void
/// is known before anybody takes it.
#[test]
fn what_a_removal_voids_is_known_before_it_counts() {
    let (mut log, _owner, alice, _bob, carol, head) = community();
    let start = add_device(&mut log, &alice, 11, &[head]);
    let news = log.channel(&alice, "news", &[start]);
    let ban = log.ban(&alice, &carol, &[news]);
    // The phone's own work, and somebody else's, is no matter.
    let phone = with(&alice, 11);
    log.channel(&phone, "phones", &[start]);
    let view = log.view();
    let mut voids = |seen: &[EntryId]| {
        let e = remove_device(&mut log, &phone, 10, seen);
        let at = log.entries.iter().position(|x| x.id() == e).expect("there");
        let mut out = view.voided_by_removal(&log.entries.remove(at));
        out.sort();
        out
    };
    let mut both = [news, ban];
    both.sort();
    assert_eq!(voids(&[start]), both);
    assert_eq!(voids(&[news]), [ban]);
    assert_eq!(voids(&[ban]), []);
    let add = log.channel(&alice, "no removal", &[start]);
    let at = log
        .entries
        .iter()
        .position(|x| x.id() == add)
        .expect("there");
    assert_eq!(view.voided_by_removal(&log.entries[at]), []);
}
