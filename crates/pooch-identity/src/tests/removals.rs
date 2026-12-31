//! Spike 15: a removed device tries to stay, and what removing
//! still can't do. Ana's devices are the laptop (10), the phone (11), which
//! is stolen, and sometimes the tablet (12). The thief's own are 20 and up.

use super::*;

const LAPTOP: u8 = 10;
const PHONE: u8 = 11;
const TABLET: u8 = 12;

struct Ana {
    log: Log,
    id: IdentityId,
    /// Everything up to here is known to all her devices.
    start: EntryId,
}

/// Ana with a laptop, a phone it added, and `more` devices it added.
fn ana(more: &[u8]) -> Ana {
    let (mut log, g) = Log::new(&key(1));
    let id = log.new_identity(&key(LAPTOP), &[g]);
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

    /// Ana's devices, for someone who holds everything, whatever order it
    /// came in.
    fn devices(&self) -> Vec<u8> {
        let mut all: Vec<u8> = Vec::new();
        for (round, order) in orders(&self.log.entries).into_iter().enumerate() {
            let mut graph = CausalGraph::new();
            for e in &order {
                graph.insert(e.id(), &e.entry().parents).unwrap();
            }
            let ids = Identities::resolve(&graph, &order);
            let set = graph.closure_of_ids(&graph.heads());
            let now: Vec<u8> = (1..=60)
                .filter(|n| ids.device_valid_in(&graph, &self.id, &key(*n).public(), &set))
                .collect();
            assert!(round == 0 || now == all, "the order changed the answer");
            all = now;
        }
        all
    }

    fn label(&self, e: EntryId) -> Label<IdReason> {
        self.log.label(&self.log.resolve(), e).unwrap()
    }
}

/// The entries as written, and with each entry in turn held back as long as
/// possible (what builds on it waits too).
pub(super) fn orders(entries: &[SignedEntry]) -> Vec<Vec<SignedEntry>> {
    let mut out = vec![entries.to_vec()];
    for held in entries.iter().skip(1) {
        let mut late: Vec<SignedEntry> = vec![held.clone()];
        let mut first: Vec<SignedEntry> = Vec::new();
        for e in entries.iter().filter(|e| e.id() != held.id()) {
            let waits = e
                .entry()
                .parents
                .iter()
                .any(|p| late.iter().any(|l| l.id() == *p));
            if waits { &mut late } else { &mut first }.push(e.clone());
        }
        first.extend(late);
        out.push(first);
    }
    out
}

/// The attack as it was first found.
#[test]
fn a_stolen_device_cant_cancel_its_removal_with_a_circle() {
    let mut a = ana(&[]);
    let start = a.start;
    let gone = a.remove(LAPTOP, PHONE, &[start]);
    // The thief's app pretends it hasn't heard.
    let q = a.add(PHONE, 20, &[start]);
    let back = a.remove(PHONE, LAPTOP, &[q]);
    assert!(
        !a.devices().contains(&PHONE),
        "the stolen phone is still in"
    );
    // As if they had simply removed each other.
    assert_eq!(a.devices(), Vec::<u8>::new());
    assert_eq!(a.label(gone), Label::Contested);
    assert_eq!(a.label(back), Label::Contested);
    assert_eq!(a.label(q), Label::Out(IdReason::ConcurrentRevocation));
}

#[test]
fn the_circle_doesnt_work_a_second_time_either() {
    let mut a = ana(&[TABLET]);
    let start = a.start;
    let first = a.remove(LAPTOP, PHONE, &[start]);
    let q = a.add(PHONE, 20, &[start]);
    let back = a.remove(PHONE, LAPTOP, &[q]);
    // The tablet saw all that, and removes the phone and its helper again:
    // there is nothing left to remove.
    let again = a.remove(TABLET, PHONE, &[first, back]);
    assert_eq!(a.label(again), Label::Out(IdReason::DeviceNotInIdentity));
    // The tablet hadn't seen it, and the thief answers that one as well.
    let second = a.remove(TABLET, PHONE, &[start]);
    let q2 = a.add(PHONE, 21, &[back]);
    a.remove(PHONE, TABLET, &[q2]);
    for d in [PHONE, 20, 21] {
        assert!(!a.devices().contains(&d), "{d} is still in");
    }
    assert_eq!(a.label(second), Label::Contested);
}

#[test]
fn a_chain_of_added_devices_doesnt_help() {
    let mut a = ana(&[]);
    let start = a.start;
    a.remove(LAPTOP, PHONE, &[start]);
    let mut seen = a.add(PHONE, 20, &[start]);
    for n in 20..30 {
        seen = a.add(n, n + 1, &[seen]);
    }
    a.remove(30, LAPTOP, &[seen]);
    assert_eq!(a.devices(), Vec::<u8>::new(), "nobody the thief added");
}

#[test]
fn a_removal_signed_by_the_added_device_doesnt_help() {
    let mut a = ana(&[]);
    let start = a.start;
    let gone = a.remove(LAPTOP, PHONE, &[start]);
    let q = a.add(PHONE, 20, &[start]);
    let back = a.remove(20, LAPTOP, &[q]);
    // It was a device as far as it could know, so the laptop is out as
    // well: no more than the phone could have done by itself.
    assert_eq!(a.devices(), Vec::<u8>::new());
    assert_eq!(a.label(gone), Label::Contested);
    assert_eq!(a.label(back), Label::In);
}

/// No circle at all: the thief added a device long before, and it takes the
/// laptop out. Letting additions fall first wouldn't help here.
#[test]
fn a_device_added_long_before_cant_bring_the_phone_back() {
    let mut a = ana(&[]);
    let start = a.start;
    let q = a.add(PHONE, 20, &[start]);
    let r1 = a.remove(LAPTOP, PHONE, &[q]);
    a.remove(20, LAPTOP, &[q]);
    assert_eq!(a.devices(), [20], "Ana hasn't removed that one");
    // Once she has, it is out for good too.
    a.remove(LAPTOP, 20, &[r1]);
    assert_eq!(a.devices(), Vec::<u8>::new());
}

/// Ana removes both of the thief's devices; one retaliates. Up to spike 14
/// that voided the removal of the other.
#[test]
fn one_removed_device_cant_save_the_other() {
    let mut a = ana(&[]);
    let start = a.start;
    let q = a.add(PHONE, 20, &[start]);
    let r1 = a.remove(LAPTOP, PHONE, &[q]);
    a.remove(LAPTOP, 20, &[r1]);
    a.remove(PHONE, LAPTOP, &[q]);
    assert_eq!(a.devices(), Vec::<u8>::new());
}

/// The circle runs through two of Ana's devices: the one that removes the
/// phone was itself added at that moment, by one the thief removes.
#[test]
fn a_circle_through_two_honest_devices_doesnt_help() {
    let mut a = ana(&[]);
    let start = a.start;
    let tablet = a.add(LAPTOP, TABLET, &[start]);
    let gone = a.remove(TABLET, PHONE, &[tablet]);
    let q = a.add(PHONE, 20, &[start]);
    a.remove(20, LAPTOP, &[q]);
    // The tablet's own addition falls with the laptop. What it removed
    // stays removed.
    assert_eq!(a.devices(), Vec::<u8>::new());
    assert_eq!(a.label(tablet), Label::Out(IdReason::ConcurrentRevocation));
    assert_eq!(a.label(gone), Label::In);
}

/// Three devices: the thief can't stay, but can take every device out that
/// existed when the phone was removed. That is the price, and it has no
/// answer in the signed history.
#[test]
fn with_three_devices_the_thief_is_out_and_can_take_the_others_along() {
    let mut a = ana(&[TABLET]);
    let start = a.start;
    let gone = a.remove(LAPTOP, PHONE, &[start]);
    assert_eq!(a.devices(), [LAPTOP, TABLET]);
    let back = a.remove(PHONE, LAPTOP, &[start]);
    assert_eq!(a.devices(), [TABLET]);
    // What the tablet does now counts: a new laptop.
    a.add(TABLET, 13, &[gone, back]);
    assert_eq!(a.devices(), [TABLET, 13]);
    // Unless the thief removes it too, with the devices it added since.
    a.remove(PHONE, TABLET, &[start]);
    assert_eq!(a.devices(), Vec::<u8>::new());
}

/// Devices added by someone who knew of the removal can't be removed by the
/// removed one: to name them, it would have to admit knowing.
#[test]
fn a_removed_device_cant_remove_devices_added_after_it() {
    let mut a = ana(&[TABLET]);
    let start = a.start;
    let gone = a.remove(LAPTOP, PHONE, &[start]);
    let new = a.add(TABLET, 13, &[gone]);
    let q = a.add(PHONE, 20, &[start]);
    for (by, seen) in [(PHONE, vec![new]), (20, vec![q, new])] {
        let e = a.remove(by, 13, &seen);
        assert_eq!(a.label(e), Label::Out(IdReason::SignerNotValid));
    }
    // Nor by pretending: it never heard of that device.
    let e = a.remove(PHONE, 13, &[start]);
    assert_eq!(a.label(e), Label::Out(IdReason::DeviceNotInIdentity));
    assert_eq!(a.devices(), [LAPTOP, TABLET, 13]);
}

/// The exception in the promise: whoever knew it was removed itself removes
/// nobody.
#[test]
fn a_remover_that_knew_it_was_removed_counts_for_nothing() {
    let mut a = ana(&[TABLET]);
    let start = a.start;
    let gone = a.remove(LAPTOP, PHONE, &[start]);
    let e = a.remove(PHONE, TABLET, &[gone]);
    assert_eq!(a.label(e), Label::Out(IdReason::SignerNotValid));
    assert_eq!(a.devices(), [LAPTOP, TABLET]);
}

/// Circles of removals alone, with a bystander.
#[test]
fn a_circle_of_removals_only_removes_all_of_them() {
    let mut a = ana(&[TABLET, 13]);
    let start = a.start;
    let circle = [
        a.remove(LAPTOP, PHONE, &[start]),
        a.remove(PHONE, TABLET, &[start]),
        a.remove(TABLET, LAPTOP, &[start]),
    ];
    for r in circle {
        assert_eq!(a.label(r), Label::Contested);
    }
    assert_eq!(a.devices(), [13]);
}

/// The first device of all is no different, stolen or not.
#[test]
fn the_first_device_has_no_say_over_the_others() {
    let mut a = ana(&[TABLET]);
    let start = a.start;
    let gone = a.remove(TABLET, LAPTOP, &[start]);
    let q = a.add(LAPTOP, 20, &[start]);
    a.remove(20, TABLET, &[q]);
    assert_eq!(a.label(gone), Label::Contested);
    assert_eq!(a.devices(), [PHONE]);
    // The person is still the same one.
    let ids = a.log.resolve();
    assert!(ids.identities().contains(&a.id));
    assert!(ids.genesis(&a.log.graph, &a.id).is_some());
}

/// A device can leave by itself, and what it adds behind its own back is
/// void.
#[test]
fn a_device_that_removes_itself_is_out() {
    let mut a = ana(&[]);
    let start = a.start;
    let bye = a.remove(PHONE, PHONE, &[start]);
    let q = a.add(PHONE, 20, &[start]);
    assert_eq!(a.label(bye), Label::In);
    assert_eq!(a.label(q), Label::Out(IdReason::ConcurrentRevocation));
    assert_eq!(a.devices(), [LAPTOP]);
}

/// Another identity that claims the same device key can't drag a removal
/// into a circle.
#[test]
fn a_circle_through_another_identity_doesnt_help() {
    let mut a = ana(&[]);
    let start = a.start;
    a.remove(LAPTOP, PHONE, &[start]);
    // Mallory names the thief's next device as hers, knowing of it, and one
    // the thief names in turn.
    let q = a.add(PHONE, 20, &[start]);
    let mallory = a.log.new_identity(&key(40), &[q]);
    let m = a.log.add(&key(40), mallory, &key(41), &[mallory]);
    let hers = a.log.add(&key(40), mallory, &key(20), &[m]);
    let q2 = a.add(PHONE, 41, &[m]);
    a.remove(PHONE, LAPTOP, &[q2, hers]);
    assert_eq!(a.devices(), Vec::<u8>::new());
    // The phone's addition is void, so the key is free for her.
    assert_eq!(a.label(hers), Label::In);
}

/// An agent is an identity of its own, with devices of its own: the same
/// rule, and nothing its owner's devices do touches them.
#[test]
fn an_agents_devices_follow_the_same_rule_and_only_their_own_chain() {
    let mut a = ana(&[]);
    let start = a.start;
    let agent = a.log.write(
        &key(50),
        Hash::ZERO,
        Body::IdentityGenesis(IdentityGenesis::Agent { of: a.id }),
        &[start],
    );
    let second = a.log.add(&key(50), agent, &key(51), &[agent]);
    // Ana's phone goes; her agent stays, wherever it runs.
    a.remove(LAPTOP, PHONE, &[second]);
    let ids = a.log.resolve();
    let heads = a.log.graph.heads();
    assert!(a.log.valid(&ids, agent, &key(50), &heads));
    assert!(a.log.valid(&ids, agent, &key(51), &heads));
    // Its owner's devices can't remove the agent's.
    let e = a.log.remove(&key(LAPTOP), agent, &key(51), &heads);
    assert_eq!(a.label(e), Label::Out(IdReason::SignerNotValid));
    // The same circle, in the agent's chain.
    a.log.remove(&key(50), agent, &key(51), &[second]);
    let q = a.log.add(&key(51), agent, &key(52), &[second]);
    a.log.remove(&key(51), agent, &key(50), &[q]);
    let ids = a.log.resolve();
    let heads = a.log.graph.heads();
    for d in [51, 52] {
        assert!(!a.log.valid(&ids, agent, &key(d), &heads), "{d}");
    }
}

/// **Not solved, on purpose** (see the gaps in `docs/poc/spike-15.md`): a
/// device removed years ago can still sign "remove the laptop" as if it had
/// never heard of its own removal. Nothing in the entries says when it was
/// written. This pins what happens today; a recovery code or the server's
/// signed order would have to change it.
#[test]
fn gap_a_device_removed_long_ago_can_still_take_the_others_out() {
    let mut a = ana(&[]);
    let start = a.start;
    let gone = a.remove(LAPTOP, PHONE, &[start]);
    // Years later, with two devices added since, one by the other.
    let mut seen = a.add(LAPTOP, 13, &[gone]);
    seen = a.add(13, 14, &[seen]);
    for n in 0..50 {
        let sig = a.log.new_identity(&key(100 + n), &[seen]);
        seen = sig;
    }
    assert_eq!(a.devices(), [LAPTOP, 13, 14]);
    let late = a.remove(PHONE, LAPTOP, &[start]);
    assert_eq!(a.label(late), Label::Contested);
    assert_eq!(
        a.devices(),
        Vec::<u8>::new(),
        "the laptop, and all it added since"
    );
}

#[test]
fn a_removed_device_is_told_apart_from_an_unknown_one() {
    let mut a = ana(&[]);
    let start = a.start;
    a.remove(LAPTOP, PHONE, &[start]);
    a.add(PHONE, 20, &[start]);
    let ids = a.log.resolve();
    let graph = &a.log.graph;
    let all = graph.closure_of_ids(&graph.heads());
    let gone = |d: u8| ids.device_gone(graph, &a.id, &key(d).public(), &all);
    assert!(gone(PHONE) && gone(20));
    assert!(!gone(LAPTOP), "still a device");
    assert!(!gone(33), "never heard of");
    assert!(!ids.device_gone(graph, &a.log.community, &key(PHONE).public(), &all));
}
