//! Spike 17: recovery codes against dishonest devices. Ana's devices are
//! the laptop (10), the phone (11), which is stolen, and sometimes the
//! tablet (12). The thief's own are 20 and up, her new ones 40 and up. The
//! keys made from her codes are 101, 102, …

use super::removals::orders;
use super::*;

const LAPTOP: u8 = 10;
const PHONE: u8 = 11;
const TABLET: u8 = 12;
const NEW: u8 = 40;
const CODE: u8 = 101;

struct Ana {
    log: Log,
    id: IdentityId,
    /// Everything up to here is known to all her devices.
    start: EntryId,
}

fn person(code: u8) -> IdentityGenesis {
    IdentityGenesis::Person {
        recovery: key(code).public(),
    }
}

fn ana(code: Option<u8>, more: &[u8]) -> Ana {
    let (mut log, g) = Log::new(&key(1));
    // Without one: it can't be a person's.
    let genesis = Body::IdentityGenesis(match code {
        Some(c) => person(c),
        None => IdentityGenesis::Server,
    });
    let id = log.write(&key(LAPTOP), Hash::ZERO, genesis, &[g]);
    let mut start = id;
    for d in [PHONE].iter().chain(more) {
        start = log.add(&key(LAPTOP), id, &key(*d), &[start]);
    }
    Ana { log, id, start }
}

impl Ana {
    fn add(&mut self, by: u8, new: u8, seen: &[EntryId]) -> EntryId {
        self.log.add(&key(by), self.id, &key(new), seen)
    }

    fn remove(&mut self, by: u8, gone: u8, seen: &[EntryId]) -> EntryId {
        self.log.remove(&key(by), self.id, &key(gone), seen)
    }

    /// The code whose key is `code` names `devices`; the one after it is
    /// `code + 1`.
    fn recover(&mut self, code: u8, devices: &[u8], seen: &[EntryId]) -> EntryId {
        self.recover_to(code, code + 1, devices, seen)
    }

    fn recover_to(&mut self, code: u8, next: u8, devices: &[u8], seen: &[EntryId]) -> EntryId {
        let body = Body::IdentityRecover(pooch_wire::body::IdentityRecover {
            next: key(next).public(),
            devices: Some(devices.iter().map(|d| key(*d).public()).collect()),
        });
        self.log.write(&key(code), self.id, body, seen)
    }

    fn replace(&mut self, code: u8, next: u8, seen: &[EntryId]) -> EntryId {
        let body = Body::IdentityRecover(pooch_wire::body::IdentityRecover {
            next: key(next).public(),
            devices: None,
        });
        self.log.write(&key(code), self.id, body, seen)
    }

    /// Ana's devices, for someone who holds everything, whatever order it
    /// came in.
    fn devices(&self) -> Vec<u8> {
        let mut all: Option<Vec<u8>> = None;
        for order in orders(&self.log.entries) {
            let mut graph = CausalGraph::new();
            for e in &order {
                graph.insert(e.id(), &e.entry().parents).unwrap();
            }
            let ids = Identities::resolve(&graph, &order);
            let set = graph.closure_of_ids(&graph.heads());
            let now: Vec<u8> = (1..=60)
                .filter(|n| ids.device_valid_in(&graph, &self.id, &key(*n).public(), &set))
                .collect();
            let mut listed: Vec<PublicKey> = now.iter().map(|n| key(*n).public()).collect();
            listed.sort();
            assert_eq!(
                ids.devices_in(&graph, &self.id, &set),
                listed,
                "two answers"
            );
            let first = all.get_or_insert_with(|| now.clone());
            assert_eq!(*first, now, "the order changed the answer");
        }
        all.unwrap()
    }

    fn label(&self, e: EntryId) -> Label<IdReason> {
        self.log.label(&self.log.resolve(), e).unwrap()
    }

    fn heads(&self) -> Vec<EntryId> {
        self.log.graph.heads()
    }

    fn open_keys(&self) -> Vec<PublicKey> {
        let set = self.log.graph.closure_of_ids(&self.heads());
        self.log
            .resolve()
            .recovery_keys_in(&self.log.graph, &self.id, &set)
    }
}

/// The gap of spike 15, with a code: the thief put every other device out.
#[test]
fn g1_the_code_gets_the_account_back_after_a_complete_lockout() {
    let mut a = ana(Some(CODE), &[TABLET]);
    let x = a.remove(PHONE, LAPTOP, &[a.start]);
    let y = a.remove(PHONE, TABLET, &[x]);
    let q = a.add(PHONE, 20, &[y]);
    assert_eq!(a.devices(), [PHONE, 20], "locked out");
    a.recover(CODE, &[NEW], &[q]);
    assert_eq!(a.devices(), [NEW]);
}

/// Also if nobody is left: all of them removed each other.
#[test]
fn g1_the_code_works_when_no_device_is_left() {
    let mut a = ana(Some(CODE), &[]);
    a.remove(PHONE, LAPTOP, &[a.start]);
    a.remove(LAPTOP, PHONE, &[a.start]);
    assert_eq!(a.devices(), Vec::<u8>::new());
    let heads = a.heads();
    a.recover(CODE, &[NEW], &heads);
    assert_eq!(a.devices(), [NEW]);
}

/// The person who recovers may not have seen what the thief did, and the
/// thief may do more meanwhile and afterwards.
#[test]
fn g1_nothing_a_device_signs_undoes_a_recovery() {
    let mut a = ana(Some(CODE), &[]);
    let start = a.start;
    let r = a.recover(CODE, &[NEW], &[start]);
    let hidden = a.add(PHONE, 20, &[start]);
    let out = a.remove(PHONE, NEW, &[r]);
    let more = a.remove(20, NEW, &[r, hidden]);
    let again = a.add(PHONE, 21, &[r]);
    assert_eq!(a.devices(), [NEW]);
    for e in [out, more, again] {
        assert_eq!(a.label(e), Label::Out(IdReason::SignerNotValid));
    }
    assert_eq!(a.label(hidden), Label::Out(IdReason::Overruled));
}

/// G2: only the code's own key signs a recovery.
#[test]
fn g2_no_device_can_use_replace_or_set_a_code() {
    let mut a = ana(Some(CODE), &[]);
    let start = a.start;
    // With its own key, as a recovery and as a mere replacement.
    let own = a.recover_to(PHONE, 200, &[20], &[start]);
    let swap = a.replace(PHONE, 200, &[start]);
    // And then with the code it would have set.
    let next = a.recover_to(200, 201, &[20], &[own, swap]);
    for e in [own, swap, next] {
        assert_eq!(a.label(e), Label::Out(IdReason::WrongRecoveryKey));
    }
    assert_eq!(a.devices(), [LAPTOP, PHONE]);
    assert_eq!(a.open_keys(), [key(CODE).public()]);
    // The real one still works.
    let heads = a.heads();
    a.recover(CODE, &[NEW], &heads);
    assert_eq!(a.devices(), [NEW]);
}

/// G2, for somebody who has no code: nobody can give them one, not even
/// their own devices.
#[test]
fn g2_an_identity_without_a_code_never_gets_one() {
    let mut a = ana(None, &[]);
    let start = a.start;
    for e in [
        a.recover(LAPTOP, &[NEW], &[start]),
        a.replace(PHONE, CODE, &[start]),
        a.recover(CODE, &[NEW], &[start]),
    ] {
        assert_eq!(a.label(e), Label::Out(IdReason::NoRecoveryCode));
    }
    assert_eq!(a.devices(), [LAPTOP, PHONE]);
    assert!(a.open_keys().is_empty());
}

/// Somebody else's code, or somebody who copied Ana's public half into
/// their own identity.
#[test]
fn g2_a_code_speaks_only_for_its_own_identity() {
    let mut a = ana(Some(CODE), &[]);
    let start = a.start;
    let copy = Body::IdentityGenesis(person(CODE));
    let mallory = a.log.write(&key(30), Hash::ZERO, copy, &[start]);
    let other = Body::IdentityGenesis(person(150));
    let bob = a.log.write(&key(31), Hash::ZERO, other, &[mallory]);
    let wrong = a.recover(150, &[32], &[bob]);
    assert_eq!(a.label(wrong), Label::Out(IdReason::WrongRecoveryKey));
    a.recover(CODE, &[NEW], &[bob]);
    assert_eq!(a.devices(), [NEW]);
    let ids = a.log.resolve();
    let heads = a.heads();
    assert!(a.log.valid(&ids, mallory, &key(30), &heads));
    assert!(!a.log.valid(&ids, mallory, &key(NEW), &heads));
}

/// G3, the counterpart of `gap_a_device_removed_long_ago_…`: with a code
/// used in between, the old phone has nothing to say any more.
#[test]
fn g3_a_device_from_before_changes_nothing_years_later() {
    let mut a = ana(Some(CODE), &[TABLET]);
    let start = a.start;
    let gone = a.remove(LAPTOP, PHONE, &[start]);
    let r = a.recover(CODE, &[NEW], &[gone]);
    let desk = a.add(NEW, NEW + 1, &[r]);
    // Years later the phone pretends to know nothing of all that.
    let x = a.remove(PHONE, LAPTOP, &[start]);
    let y = a.remove(PHONE, TABLET, &[x]);
    let q = a.add(PHONE, 20, &[y]);
    // Or it says what it can about the new ones.
    a.remove(PHONE, NEW, &[q, desk]);
    a.remove(20, NEW + 1, &[q, desk]);
    a.add(20, 21, &[q, desk]);
    assert_eq!(a.devices(), [NEW, NEW + 1]);
    assert_eq!(a.label(x), Label::Out(IdReason::Overruled));
    assert_eq!(a.label(desk), Label::In);
}

/// And without a code the hole of spike 15 is still there.
#[test]
fn g3_gap_without_using_a_code_it_still_can() {
    let mut a = ana(Some(CODE), &[TABLET]);
    let start = a.start;
    a.remove(LAPTOP, PHONE, &[start]);
    let x = a.remove(PHONE, LAPTOP, &[start]);
    a.remove(PHONE, TABLET, &[x]);
    assert_eq!(a.devices(), Vec::<u8>::new());
}

/// The new devices are ordinary ones: they add, remove, and can be removed.
#[test]
fn g3_devices_added_since_count_and_can_be_removed() {
    let mut a = ana(Some(CODE), &[]);
    let r = a.recover(CODE, &[NEW], &[a.start]);
    let b = a.add(NEW, NEW + 1, &[r]);
    let c = a.add(NEW + 1, NEW + 2, &[b]);
    assert_eq!(a.devices(), [NEW, NEW + 1, NEW + 2]);
    let gone = a.remove(NEW, NEW + 1, &[b]);
    assert_eq!(a.label(c), Label::Out(IdReason::ConcurrentRevocation));
    assert_eq!(a.label(gone), Label::In);
    assert_eq!(a.devices(), [NEW]);
}

/// G7: exactly what the recovery had seen stays, a thief's work too: it
/// decides whose the devices are, and undoes nothing.
#[test]
fn g7_exactly_what_it_has_seen_stays() {
    let mut a = ana(Some(CODE), &[]);
    let start = a.start;
    let honest = a.add(LAPTOP, TABLET, &[start]);
    let theft = a.add(PHONE, 20, &[honest]);
    let r = a.recover(CODE, &[NEW], &[theft]);
    let late = a.add(PHONE, 21, &[theft]);
    assert_eq!(a.label(honest), Label::In);
    assert_eq!(a.label(theft), Label::In);
    assert_eq!(a.label(late), Label::Out(IdReason::Overruled));
    let ids = a.log.resolve();
    let stands = |e: EntryId| {
        let n = a.log.graph.idx(&e).unwrap();
        ids.stands(&a.log.graph, &a.id, n)
    };
    assert!(stands(honest) && stands(r) && stands(theft) && !stands(late));
    // What was so then, was so: the tablet's work before counts as its own.
    assert!(a.log.valid(&ids, a.id, &key(TABLET), &[honest]));
    assert!(a.log.valid(&ids, a.id, &key(20), &[theft]));
    assert_eq!(a.devices(), [NEW]);
}

/// Having seen nothing but the first entry doesn't make the person
/// disappear.
#[test]
fn g7_an_identity_survives_a_recovery_that_has_seen_nothing() {
    let mut a = ana(Some(CODE), &[]);
    a.recover(CODE, &[NEW], &[a.id]);
    assert_eq!(a.devices(), [NEW]);
    let ids = a.log.resolve();
    assert!(ids.identities().contains(&a.id));
    assert_eq!(a.label(a.id), Label::In);
}

/// A device of before can be named: the code decides, also about one that
/// was removed.
#[test]
fn a_recovery_can_bring_a_removed_device_back() {
    let mut a = ana(Some(CODE), &[]);
    let gone = a.remove(PHONE, LAPTOP, &[a.start]);
    let r = a.recover(CODE, &[LAPTOP], &[gone]);
    a.add(LAPTOP, NEW, &[r]);
    assert_eq!(a.devices(), [LAPTOP, NEW]);
}

/// A code works once.
#[test]
fn a_used_code_is_refused_afterwards() {
    let mut a = ana(Some(CODE), &[]);
    let r = a.recover(CODE, &[NEW], &[a.start]);
    let again = a.recover_to(CODE, 150, &[20], &[r]);
    assert_eq!(a.label(again), Label::Out(IdReason::RecoveryKeyUsed));
    assert_eq!(a.devices(), [NEW]);
    assert_eq!(a.open_keys(), [key(CODE + 1).public()]);
    // The next one does.
    let r2 = a.recover(CODE + 1, &[NEW + 1], &[again]);
    assert_eq!(a.devices(), [NEW + 1]);
    // And neither old code changes that.
    a.recover_to(CODE, 160, &[21], &[r2]);
    a.recover_to(CODE + 1, 161, &[22], &[r2]);
    assert_eq!(a.devices(), [NEW + 1]);
}

/// Naming a used or the same key as the next one would leave none.
#[test]
fn the_next_code_must_be_new() {
    let mut a = ana(Some(CODE), &[]);
    let start = a.start;
    let same = a.recover_to(CODE, CODE, &[NEW], &[start]);
    assert_eq!(a.label(same), Label::Out(IdReason::BadRecovery));
    let r = a.recover(CODE, &[NEW], &[same]);
    let back = a.recover_to(CODE + 1, CODE, &[NEW], &[r]);
    assert_eq!(a.label(back), Label::Out(IdReason::BadRecovery));
    assert_eq!(a.open_keys(), [key(CODE + 1).public()]);
}

/// Second review, finding 1, the second lock: no key is both a recovery key
/// and a device's.
#[test]
fn r1_no_key_is_both_a_recovery_key_and_a_devices() {
    let both = IdReason::KeyOfBothKinds;
    let mut a = ana(Some(CODE), &[]);
    let start = a.start;
    // The next code is a device: one of now, one of before, and the one it
    // names itself.
    let gone = a.remove(LAPTOP, PHONE, &[start]);
    let bad = [
        a.replace(CODE, LAPTOP, &[gone]),
        a.replace(CODE, PHONE, &[gone]),
        a.recover_to(CODE, NEW, &[NEW], &[gone]),
        // A device that is a code: the one in use.
        a.recover(CODE, &[CODE], &[gone]),
        a.add(LAPTOP, CODE, &[gone]),
    ];
    for e in bad {
        assert_eq!(a.label(e), Label::Out(both.clone()));
    }
    // Which spoils nothing: the code still works, and then neither it nor
    // the next one can be added, also in a chain with a recovery.
    let heads = a.heads();
    let r = a.recover(CODE, &[NEW], &heads);
    assert_eq!(a.devices(), [NEW]);
    for code in [CODE, CODE + 1] {
        let e = a.add(NEW, code, &[r]);
        assert_eq!(a.label(e), Label::Out(both.clone()));
    }
    let own = Body::IdentityGenesis(person(LAPTOP));
    let g = a.log.write(&key(LAPTOP), Hash::ZERO, own, &[start]);
    assert_eq!(a.label(g), Label::Out(both));
}

/// Replacing a code touches no device, and the old code is worth nothing to
/// whoever has seen it.
#[test]
fn replacing_a_code_leaves_the_devices_alone() {
    let mut a = ana(Some(CODE), &[]);
    let r = a.replace(CODE, CODE + 1, &[a.start]);
    assert_eq!(a.label(r), Label::In);
    assert_eq!(a.devices(), [LAPTOP, PHONE]);
    assert_eq!(a.open_keys(), [key(CODE + 1).public()]);
    let old = a.recover_to(CODE, 150, &[20], &[r]);
    assert_eq!(a.label(old), Label::Out(IdReason::RecoveryKeyUsed));
    a.recover(CODE + 1, &[NEW], &[old]);
    assert_eq!(a.devices(), [NEW]);
}

/// Two at once with the same code: both count, everybody sees that it
/// happened, and either of the next codes settles it.
#[test]
fn two_recoveries_at_once_both_count_until_the_next_one() {
    let mut a = ana(Some(CODE), &[]);
    let start = a.start;
    let r1 = a.recover_to(CODE, 102, &[NEW], &[start]);
    let r2 = a.recover_to(CODE, 103, &[NEW + 1], &[start]);
    assert_eq!(a.devices(), [NEW, NEW + 1]);
    assert_eq!(a.label(r1), Label::Contested);
    assert_eq!(a.label(r2), Label::Contested);
    let mut open = [key(102).public(), key(103).public()];
    open.sort();
    assert_eq!(a.open_keys(), open);
    a.recover_to(102, 104, &[NEW], &[r1, r2]);
    assert_eq!(a.devices(), [NEW]);
}

/// Of two at once, a device named by both or either can remove the other's.
#[test]
fn after_two_at_once_the_devices_can_sort_it_out() {
    let mut a = ana(Some(CODE), &[]);
    let start = a.start;
    let r1 = a.recover_to(CODE, 102, &[NEW], &[start]);
    let r2 = a.recover_to(CODE, 103, &[NEW + 1], &[start]);
    a.remove(NEW, NEW + 1, &[r1, r2]);
    assert_eq!(a.devices(), [NEW]);
}

/// What the code can't do (threat model): somebody who finds a used code
/// can pretend that it wasn't used. The next code still wins.
#[test]
fn gap_a_used_code_still_works_for_someone_who_hides_that_it_was_used() {
    let mut a = ana(Some(CODE), &[]);
    let start = a.start;
    let r = a.recover(CODE, &[NEW], &[start]);
    let found = a.recover_to(CODE, 150, &[20], &[start]);
    assert_eq!(a.devices(), [20, NEW], "both");
    assert_eq!(a.label(found), Label::Contested);
    a.recover(CODE + 1, &[NEW], &[r, found]);
    assert_eq!(a.devices(), [NEW]);
}

/// It keeps an honest app from naming a key that is in use, such as the
/// server's. It doesn't stop a modified one: a recovery that hasn't seen the
/// claim counts (finding 11 of the review). That gives nobody anything, since
/// a key is always asked for together with its identity.
#[test]
fn a_recovery_cant_name_somebody_elses_device() {
    let mut a = ana(Some(CODE), &[]);
    let start = a.start;
    let founder = 1;
    let r = a.recover(CODE, &[founder], &[start]);
    assert_eq!(a.label(r), Label::Out(IdReason::BadRecovery));
    assert_eq!(a.devices(), [LAPTOP, PHONE]);
    // One that hides from its entry that the key is Bob's.
    let bob = a.log.new_identity(&key(40), &[start]);
    let r = a.recover(CODE, &[40], &[start]);
    assert_eq!(a.label(r), Label::In);
    let all = [bob, r];
    assert!(a.log.valid(&a.log.resolve(), bob, &key(40), &all));

    // And somebody who claims Ana's laptop can't keep her from naming it.
    let mut a = ana(Some(CODE), &[]);
    let start = a.start;
    let mallory = a.log.new_identity(&key(30), &[start]);
    let claim = a.log.add(&key(30), mallory, &key(LAPTOP), &[mallory]);
    a.recover(CODE, &[LAPTOP], &[claim]);
    assert!(a.devices().contains(&LAPTOP) && !a.devices().contains(&PHONE));
}

/// Finding 7 of the review: a claim that pretends to be old doesn't keep her
/// from naming it either. Neither came first, and her own hadn't seen it.
#[test]
fn f7_a_backdated_claim_doesnt_stop_a_recovery() {
    let mut a = ana(Some(CODE), &[]);
    let start = a.start;
    let g = a.log.entries[0].id();
    let mallory = a.log.new_identity(&key(30), &[g]);
    let claim = a.log.add(&key(30), mallory, &key(LAPTOP), &[mallory]);
    let r = a.recover(CODE, &[LAPTOP], &[start, claim]);
    assert_eq!(a.label(r), Label::In);
    assert_eq!(a.devices(), [LAPTOP]);
}

/// Finding 10: many recoveries by one person don't get slower and slower.
#[test]
fn f10_many_recoveries_are_worked_out_in_time() {
    let secret = |n: u32| {
        let mut seed = [9; 32];
        seed[..4].copy_from_slice(&n.to_be_bytes());
        SigningKey::from_seed(seed)
    };
    let time = |count: u32| {
        let (mut log, g) = Log::new(&key(1));
        let genesis = Body::IdentityGenesis(IdentityGenesis::Person {
            recovery: secret(0).public(),
        });
        let id = log.write(&key(LAPTOP), Hash::ZERO, genesis, &[g]);
        let mut at = id;
        for n in 0..count {
            let body = Body::IdentityRecover(pooch_wire::body::IdentityRecover {
                next: secret(n + 1).public(),
                devices: Some(vec![key(NEW).public()]),
            });
            at = log.write(&secret(n), id, body, &[at]);
        }
        let took = (0..3).map(|_| {
            let t = std::time::Instant::now();
            assert!(log.valid(&log.resolve(), id, &key(NEW), &[at]));
            t.elapsed()
        });
        took.min().unwrap()
    };
    let (half, whole) = (time(750), time(1500));
    println!("750: {half:?}, 1500: {whole:?}");
    // Cubic is 8 times.
    assert!(whole < half * 6, "{half:?}, then {whole:?}");
    // A debug build is about ten times slower than the one people run.
    let limit = if cfg!(debug_assertions) { 10 } else { 1 };
    assert!(whole.as_secs() < limit, "{whole:?}");
}

/// What a recovery hides can't be told from what was slipped in later, so
/// whoever takes it asks for what it left out: exactly what counts and isn't
/// in its past.
#[test]
fn what_a_recovery_misses_is_known_before_it_counts() {
    let mut a = ana(Some(CODE), &[]);
    let start = a.start;
    let honest = a.add(PHONE, 20, &[start]);
    // Junk in her name, signed with any key, isn't hers.
    a.add(33, 34, &[start]);
    let ids = a.log.resolve();
    let missed = |seen: EntryId| ids.missed_by(&a.id, &a.log.graph.closure_of_ids(&[seen]));
    assert_eq!(missed(start), [a.log.graph.idx(&honest).unwrap()]);
    assert_eq!(missed(honest), Vec::<usize>::new());
}

/// Somebody who had not seen the recovery judges by what they know, and the
/// history before it reads as it did.
#[test]
fn the_past_reads_as_it_did() {
    let mut a = ana(Some(CODE), &[]);
    let start = a.start;
    a.recover(CODE, &[NEW], &[start]);
    let ids = a.log.resolve();
    for d in [LAPTOP, PHONE] {
        assert!(a.log.valid(&ids, a.id, &key(d), &[start]));
        let set = a.log.graph.closure_of_ids(&a.heads());
        assert!(ids.device_gone(&a.log.graph, &a.id, &key(d).public(), &set));
        assert!(ids.put_out_by_recovery(&a.log.graph, &a.id, &key(d).public(), &set));
    }
}

/// Numbers that look random and are the same in every run.
struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 20) as usize % sides
    }
}

/// Two people whose devices claim each other's keys, and codes used in
/// between: each entry builds on one or two of the ones before.
fn history(seed: u64) -> Log {
    let mut dice = Dice(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
    let (mut log, g) = Log::new(&key(1));
    let mut people = Vec::new();
    for (first, code) in [(10, 101), (20, 151)] {
        let genesis = Body::IdentityGenesis(person(code));
        people.push((
            log.write(&key(first), Hash::ZERO, genesis, &[g]),
            vec![code],
        ));
    }
    let mut known = vec![people[0].0, people[1].0];
    for _ in 0..22 {
        let who = usize::from(dice.roll(4) == 0);
        let (id, codes) = &mut people[who];
        let mut seen: Vec<EntryId> = (0..1 + dice.roll(2))
            .map(|_| known[known.len() - 1 - dice.roll(known.len().min(6))])
            .collect();
        seen.dedup();
        let any = [10, 11, 12, 13, 20, 21];
        let (by, about) = (any[dice.roll(6)], any[dice.roll(6)]);
        let e = match dice.roll(10) {
            0..5 => log.add(&key(by), *id, &key(about), &seen),
            5..8 => log.remove(&key(by), *id, &key(about), &seen),
            _ => {
                let code = codes[dice.roll(codes.len())];
                let next = codes[codes.len() - 1] + 1;
                codes.push(next);
                let body = Body::IdentityRecover(pooch_wire::body::IdentityRecover {
                    next: key(next).public(),
                    devices: (dice.roll(5) > 0).then(|| vec![key(by).public()]),
                });
                log.write(&key(code), *id, body, &seen)
            }
        };
        known.push(e);
    }
    log
}

/// The fast way gives the same answers as the plain one.
#[test]
fn random_histories_have_the_same_answers_as_the_plain_way() {
    let cases = std::env::var("PROPTEST_CASES").ok();
    let cases = cases.and_then(|c| c.parse().ok()).unwrap_or(300);
    let mut seen = std::collections::BTreeMap::new();
    for seed in 1..=cases {
        let log = history(seed);
        let all = log.graph.closure_of_ids(&log.graph.heads());
        let ids = log.resolve();
        for nodes in ids.ops.groups(&all, |_| true).0 {
            let plain = Anew::new(&log.graph, &ids.ops, &ids.recs, &nodes).resolve_plainly(&all);
            for (n, verdict) in plain {
                assert_eq!(
                    ids.is_effective(n),
                    verdict.is_ok(),
                    "seed {seed}, entry {n}"
                );
                if let Err(e) = verdict {
                    let kind = log.entries[n].entry().kind.0;
                    *seen.entry((kind, e.to_string())).or_insert(0) += 1;
                    assert_eq!(ids.label(n), Some(&Label::Out(e)), "seed {seed}, entry {n}");
                }
            }
        }
    }
    let often = |kind: Kind, e: IdReason| seen.get(&(kind.0, e.to_string())).copied() >= Some(5);
    for (kind, e) in [
        (Kind::DEVICE_ADD, IdReason::ConcurrentRevocation),
        (Kind::DEVICE_ADD, IdReason::DeviceKeyInUse),
        (Kind::DEVICE_ADD, IdReason::Overruled),
        (Kind::DEVICE_REMOVE, IdReason::Overruled),
        (Kind::IDENTITY_RECOVER, IdReason::Overruled),
    ] {
        assert!(often(kind, e), "{seen:?}");
    }
}

/// Whether a device was one by then is worked out from the chain alone. That
/// says the same as the log of somebody who has seen no more than that.
#[test]
fn whoever_stood_by_then_is_worked_out_from_the_chain() {
    let cases = std::env::var("PROPTEST_CASES").ok();
    let cases = cases.and_then(|c| c.parse().ok()).unwrap_or(300);
    let (mut yes, mut changed) = (0, 0);
    for seed in 1..=cases {
        let log = history(seed);
        let ids = log.resolve();
        let mut dice = Dice(seed | 1);
        for _ in 0..4 {
            let heads: Vec<usize> = (0..2).map(|_| dice.roll(log.entries.len())).collect();
            let set = log.graph.closure(&heads);
            let mut then = Log::default();
            for n in set.iter() {
                then.push(log.entries[n].clone());
            }
            let (old, all) = (
                then.resolve(),
                then.graph.closure_of_ids(&then.graph.heads()),
            );
            for who in log.entries[1..3].iter().map(SignedEntry::id) {
                for d in [10, 11, 12, 13, 20, 21].map(|n| key(n).public()) {
                    let was = old.device_valid_in(&then.graph, &who, &d, &all);
                    assert_eq!(ids.stood(&log.graph, &who, &d, &set), was, "seed {seed}");
                    yes += u32::from(was);
                    let now = ids.device_valid_in(&log.graph, &who, &d, &set);
                    changed += u32::from(was != now);
                    if let Some(plain) = ids.stood_in(&log.graph, &who, &d, &set) {
                        assert!(plain || !was, "seed {seed}: it had its word");
                    }
                }
            }
        }
    }
    assert!(yes > 500 && changed > 5, "{yes}, {changed}");
}

/// A long, hostile chain doesn't make a recovery slow: neither what the
/// phone did before, nor what it adds afterwards.
#[test]
fn a_recovery_of_a_long_chain_is_worked_out_in_time() {
    let mut a = ana(Some(CODE), &[]);
    let mut at = a.start;
    let churn = |a: &mut Ana, mut at: EntryId| {
        for n in 0..400u16 {
            let mut seed = [7; 32];
            seed[..2].copy_from_slice(&n.to_be_bytes());
            let d = SigningKey::from_seed(seed);
            at = a.log.add(&key(PHONE), a.id, &d, &[at]);
            at = a.log.remove(&key(PHONE), a.id, &d, &[at]);
        }
        at
    };
    at = churn(&mut a, at);
    let r = a.recover(CODE, &[NEW], &[at]);
    churn(&mut a, r);
    let t = std::time::Instant::now();
    let ids = a.log.resolve();
    let took = t.elapsed();
    let set = a.log.graph.closure_of_ids(&a.heads());
    assert_eq!(
        ids.devices_in(&a.log.graph, &a.id, &set),
        [key(NEW).public()]
    );
    println!("{} entries: {took:?}", a.log.entries.len());
    assert!(took.as_secs() < 20, "{took:?}");
}
