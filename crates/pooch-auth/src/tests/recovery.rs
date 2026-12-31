//! Spike 17: what a recovery means for everything built on devices, and
//! random histories in which a code is used among dishonest devices.

use proptest::prelude::*;

use pooch_wire::label::Label;

use super::props::shuffled;
use super::*;

mod review;

/// `who`'s recovery, signed with `code`: `devices` are theirs from then on.
fn recover(
    log: &mut Log,
    who: &Who,
    code: SigningKey,
    next: &SigningKey,
    devices: &[&SigningKey],
    seen: &[EntryId],
) -> EntryId {
    let body = Body::IdentityRecover(IdentityRecover {
        next: next.public(),
        devices: Some(devices.iter().map(|d| d.public()).collect()),
    });
    let by = Who {
        key: code,
        id: who.id,
    };
    log.write(&by, body, seen)
}

/// The founder's, for a new device (50).
fn founders(log: &mut Log, owner: &Who, seen: &[EntryId]) -> EntryId {
    let code = key(FOUNDER_CODE);
    recover(log, owner, code, &key(201), &[&key(50)], seen)
}

fn with(who: &Who, device: u8) -> Who {
    Who {
        key: key(device),
        id: who.id,
    }
}

fn add_device(log: &mut Log, by: &Who, device: u8, seen: &[EntryId]) -> EntryId {
    let device = key(device).public();
    log.write(by, Body::DeviceAdd(DeviceChange { device }), seen)
}

/// G7: the owner is still the owner, and all that the community had stays
/// done, also what the thief did. The new device can undo that.
#[test]
fn g7_role_and_earlier_work_survive_a_recovery() {
    let (mut log, owner, alice, _bob, carol, head) = community();
    let news = log.channel(&owner, "news", &[head]);
    // From here on the thief has the owner's device.
    let theft = log.ban(&owner, &carol, &[news]);
    let up = log.role(&owner, &alice, Role::Mod, &[theft]);
    let r = founders(&mut log, &owner, &[up]);
    let new = with(&owner, 50);
    let mine = log.channel(&new, "again", &[r]);
    let state = log.view().state();
    assert_eq!(state.role(&owner.id), Some(Role::Owner));
    assert_eq!(state.role(&alice.id), Some(Role::Mod));
    assert!(state.channels.contains_key(&news) && state.channels.contains_key(&mine));
    assert!(state.is_banned(&carol.id), "a recovery undoes nothing");
    let un = log.unban(&new, &carol, &[mine]);
    log.role(&new, &alice, Role::Admin, &[un]);
    let state = log.view().state();
    assert!(!state.is_banned(&carol.id));
    assert_eq!(state.role(&alice.id), Some(Role::Admin));
}

/// G3 for everything but devices: nothing an old device signs later counts,
/// whatever it claims to have seen.
#[test]
fn g3_an_old_device_has_no_authority_left() {
    let (mut log, owner, alice, _bob, carol, head) = community();
    let r = founders(&mut log, &owner, &[head]);
    let backdated = log.ban(&owner, &carol, &[head]);
    let open = log.ban(&owner, &alice, &[r]);
    let view = log.view();
    assert_eq!(invalid(view.verdict(&backdated)), Reason::Overruled);
    assert!(!view.is_effective(&open));
    let state = view.state();
    assert!(state.is_member(&carol.id) && state.is_member(&alice.id));
}

/// A limit, which needs a dishonest server: the same code was used twice.
/// The recovery that brought device 50 has been replaced, but 50 still acts
/// by hiding that and building on the *other* one, which never named it.
/// The next recovery that has seen both ends it.
#[test]
fn gap_a_code_used_twice_lets_a_replaced_device_act() {
    let (mut log, owner, _alice, _bob, _carol, head) = community();
    let one = founders(&mut log, &owner, &[head]);
    let code = key(FOUNDER_CODE);
    let two = recover(&mut log, &owner, code, &key(202), &[&key(51)], &[head]);
    recover(&mut log, &owner, key(201), &key(203), &[&key(52)], &[one]);
    let old = with(&owner, 50);
    let before = log.view();
    assert_eq!(before.recoveries_of(&owner.id).len(), 2);
    assert!(!before.device_valid_at(&owner.id, &old.key.public(), &before.heads()));
    let add = add_device(&mut log, &old, 60, &[one, two]);
    let act = log.channel(&old, "x", &[one, two]);
    let view = log.view();
    assert!(view.is_effective(&add) && view.is_effective(&act));

    let seen = before.heads();
    recover(&mut log, &owner, key(203), &key(204), &[&key(53)], &seen);
    let view = log.view();
    assert!(!view.is_effective(&add) && !view.is_effective(&act));
    assert_eq!(view.devices_of(&owner.id).len(), 1);
}

/// Nor does it make a role that somebody "had" when they acted.
#[test]
fn g3_a_role_slipped_in_later_helps_nobody() {
    let (mut log, owner, _alice, _bob, carol, head) = community();
    let r = founders(&mut log, &owner, &[head]);
    let up = log.role(&owner, &carol, Role::Admin, &[head]);
    let ch = log.channel(&carol, "x", &[up]);
    log.channel(&with(&owner, 50), "y", &[r]);
    let view = log.view();
    assert!(!view.is_effective(&up) && !view.is_effective(&ch));
    assert_eq!(view.state().role(&carol.id), Some(Role::Member));
}

/// G6: a ban or a removal of the person holds, whether it came before the
/// recovery, after it, or at the same time.
#[test]
fn g6_a_recovery_doesnt_undo_a_ban_or_removal_of_the_person() {
    for ban in [true, false] {
        for when in 0..3 {
            let (mut log, owner, _alice, _bob, carol, head) = community();
            let put_out = |log: &mut Log, seen: &[EntryId]| {
                if ban {
                    log.ban(&owner, &carol, seen)
                } else {
                    log.remove(&owner, &carol, seen)
                }
            };
            let back = |log: &mut Log, seen: &[EntryId]| {
                recover(log, &carol, code_of(30), &key(201), &[&key(50)], seen)
            };
            match when {
                0 => {
                    let b = put_out(&mut log, &[head]);
                    back(&mut log, &[b]);
                }
                1 => {
                    let r = back(&mut log, &[head]);
                    put_out(&mut log, &[r]);
                }
                _ => {
                    put_out(&mut log, &[head]);
                    back(&mut log, &[head]);
                }
            }
            let view = log.view();
            // The recovery itself worked: it is about the devices.
            assert!(view.device_valid_at(&carol.id, &key(50).public(), &view.heads()));
            let state = view.state();
            assert!(!state.is_member(&carol.id), "ban {ban}, case {when}");
            assert_eq!(state.is_banned(&carol.id), ban);
        }
    }
}

/// G7: a recovered owner's agent stays certified.
#[test]
fn g7_an_agent_stays() {
    let (mut log, owner, _alice, _bob, _carol, head) = community();
    let agent = log.identity_with(60, Some(owner.id), &[head]);
    let member = log.add(&owner, &agent, &[agent.id]);
    let cert = log.write(
        &owner,
        Body::AgentCert(AgentCert {
            agent: agent.id,
            provider: "local".into(),
            memory: false,
            requested: AgentCaps::all(),
            ask: Scope::default(),
            command: Scope::default(),
            expires_at: None,
        }),
        &[member],
    );
    founders(&mut log, &owner, &[cert]);
    let view = log.view();
    assert!(view.state().agents.contains_key(&agent.id));
    assert!(view.device_valid_at(&agent.id, &agent.key.public(), &view.heads()));
}

/// A message by an old device: before the recovery it is a message like any
/// other; citing something newer, it is flagged as with a removed device,
/// and needs the server's word on when it came; after it, it is nothing.
#[test]
fn g3_messages_of_old_devices() {
    let (mut log, owner, _alice, _bob, carol, head) = community();
    let general = log.channel(&owner, "general", &[head]);
    let r = recover(
        &mut log,
        &carol,
        code_of(30),
        &key(201),
        &[&key(50)],
        &[general],
    );
    let aside = log.channel(&owner, "aside", &[general]);
    let view = log.view();
    let check = |d: u8, heads: &[EntryId]| {
        view.check_content(&carol.id, &key(d).public(), heads, &general)
            .verdict
    };
    assert_eq!(check(30, &[general]), ContentVerdict::Valid);
    assert_eq!(
        check(30, &[aside]),
        ContentVerdict::Flagged(ContentFlag::ConcurrentWithDeviceRevocation)
    );
    let gone = ContentVerdict::Invalid(ContentReason::DeviceNotValid);
    assert_eq!(check(30, &[r]), gone);
    assert_eq!(check(50, &[r]), ContentVerdict::Valid);
    // Spike 8: whether it came before or after the recovery is asked of the
    // server's statements.
    let r = view.graph().idx(&r).unwrap();
    let cuts = view.cut_offs(&carol.id, &key(30).public(), &view.closure(&[general]));
    assert_eq!(cuts, [r]);
}

/// What other parts read off a view.
#[test]
fn the_view_tells_what_a_recovery_did() {
    let (mut log, _owner, _alice, _bob, carol, head) = community();
    let two = add_device(&mut log, &carol, 31, &[head]);
    let r = recover(
        &mut log,
        &carol,
        code_of(30),
        &key(201),
        &[&key(50)],
        &[two],
    );
    add_device(&mut log, &with(&carol, 50), 51, &[r]);
    let view = log.view();
    let k = |n: u8| key(n).public();
    let mine: Vec<PublicKey> = view.devices_of(&carol.id).iter().map(|d| d.0).collect();
    assert_eq!(mine, [k(50), k(51)]);
    assert!(view.recovered_at(&carol.id, &k(50)).is_some());
    assert!(view.recovered_at(&carol.id, &k(51)).is_none());
    assert_eq!(view.recoveries_of(&carol.id), [r]);
    assert_eq!(view.recovery_keys_of(&carol.id), [k(201)]);
    for (viewer, ours) in [(50, true), (31, false)] {
        let fates = view.device_fates(&carol.id, &k(viewer));
        for old in [30, 31] {
            let f = fates.iter().find(|f| f.device == k(old)).unwrap();
            assert!(!f.now && f.recovery.is_some() && f.ours == ours);
            assert!(view.put_out_by_recovery(&carol.id, &k(old)));
        }
        let f = fates.iter().find(|f| f.device == k(50)).unwrap();
        assert!(f.now && f.recovery.is_some() && f.added.is_none());
    }
}

// ---------------------------------------------------------------- random

/// One step of a random history around Alice (first device `key(10)`), who
/// is an admin as long as nobody changes that.
#[derive(Clone, Debug)]
enum Op {
    /// Device `by` adds or removes device `n`, claiming to have seen two
    /// entries picked at random.
    Device {
        by: usize,
        n: usize,
        add: bool,
        seen: [prop::sample::Index; 2],
    },
    /// Somebody bans, lets in, promotes or demotes somebody, or makes a
    /// channel: `by` is one of her devices, or 10 for the owner, 11 for Bob
    /// and 12 for Carol.
    Act {
        by: usize,
        what: u8,
        whom: usize,
        seen: [prop::sample::Index; 2],
    },
    /// Somebody uses one of the codes there have been, for one or two of
    /// her new devices.
    Recover {
        code: prop::sample::Index,
        n: usize,
        both: bool,
        seen: [prop::sample::Index; 2],
    },
}

/// Alice's devices of before and the thief's.
const OLD: [u8; 6] = [10, 11, 12, 13, 14, 15];
/// Her devices after a recovery. Only they are honest.
const NEW: [u8; 4] = [50, 51, 52, 53];

fn any_device(n: usize) -> u8 {
    [&OLD[..], &NEW[..]].concat()[n]
}

fn step() -> impl Strategy<Value = Op> {
    let at = any::<prop::sample::Index>;
    prop_oneof![
        6 => (0..10usize, 0..10usize, any::<bool>(), [at(), at()])
            .prop_map(|(by, n, add, seen)| Op::Device { by, n, add, seen }),
        5 => (0..13usize, 0..8u8, 0..4usize, [at(), at()])
            .prop_map(|(by, what, whom, seen)| Op::Act { by, what, whom, seen }),
        2 => (at(), 0..4usize, any::<bool>(), [at(), at()])
            .prop_map(|(code, n, both, seen)| Op::Recover { code, n, both, seen }),
    ]
}

struct Played {
    log: Log,
    owner: Who,
    alice: Who,
    bob: Who,
    carol: Who,
    /// The keys made from the codes there have been.
    codes: Vec<SigningKey>,
    first: usize,
}

fn play(ops: &[Op]) -> Played {
    let (mut log, owner, alice, bob, carol, head) = community();
    let mut at = head;
    for d in [11, 12] {
        at = add_device(&mut log, &alice, d, &[at]);
    }
    let first = log.entries.len() - 1;
    let mut p = Played {
        log,
        owner,
        alice,
        bob,
        carol,
        codes: vec![code_of(10)],
        first,
    };
    p.go_on(ops);
    p
}

impl Played {
    fn known(&self) -> Vec<EntryId> {
        self.log.entries[self.first..]
            .iter()
            .map(|e| e.id())
            .collect()
    }

    fn person(&self, n: usize) -> Who {
        let who = [&self.owner, &self.bob, &self.carol, &self.alice][n];
        Who {
            key: who.key.duplicate(),
            id: who.id,
        }
    }

    fn go_on(&mut self, ops: &[Op]) {
        for op in ops {
            let known = self.known();
            let pick = |two: &[prop::sample::Index; 2]| {
                let mut out = two.iter().map(|i| *i.get(&known)).collect::<Vec<_>>();
                out.sort();
                out.dedup();
                out
            };
            match op {
                Op::Device { by, n, add, seen } => {
                    // Her honest devices don't add the thief's.
                    let (by, mut n) = (any_device(*by), any_device(*n));
                    if NEW.contains(&by) && *add && !NEW.contains(&n) {
                        n = NEW[usize::from(n) % NEW.len()];
                    }
                    let device = key(n).public();
                    let body = if *add {
                        Body::DeviceAdd(DeviceChange { device })
                    } else {
                        Body::DeviceRemove(DeviceChange { device })
                    };
                    let by = with(&self.alice, by);
                    self.log.write(&by, body, &pick(seen));
                }
                Op::Act {
                    by,
                    what,
                    whom,
                    seen,
                } => {
                    let by = if *by < 10 {
                        with(&self.alice, any_device(*by))
                    } else {
                        self.person(*by - 10)
                    };
                    let (whom, seen) = (self.person(*whom), pick(seen));
                    match what {
                        0 => self.log.ban(&by, &whom, &seen),
                        1 => self.log.unban(&by, &whom, &seen),
                        2 => self.log.add(&by, &whom, &seen),
                        3 => self.log.remove(&by, &whom, &seen),
                        4 => self.log.role(&by, &whom, Role::Admin, &seen),
                        5 => self.log.role(&by, &whom, Role::Member, &seen),
                        _ => self.log.channel(&by, "x", &seen),
                    };
                }
                Op::Recover {
                    code,
                    n,
                    both,
                    seen,
                } => {
                    let seen = pick(seen);
                    let mut devices = vec![key(NEW[*n])];
                    if *both {
                        devices.push(key(NEW[(n + 1) % NEW.len()]));
                    }
                    let code = code.get(&self.codes).duplicate();
                    self.recover(code, &devices, &seen);
                }
            }
        }
    }

    fn recover(&mut self, code: SigningKey, devices: &[SigningKey], seen: &[EntryId]) -> EntryId {
        let mut s = [0xaa; 32];
        s[1] = self.codes.len() as u8;
        let next = SigningKey::from_seed(s);
        let named: Vec<&SigningKey> = devices.iter().collect();
        let id = recover(&mut self.log, &self.alice, code, &next, &named, seen);
        self.codes.push(next);
        id
    }

    /// Alice's code that hasn't been used, for the device `key(90)`, seeing
    /// everything.
    fn recover_now(&mut self) -> EntryId {
        let view = self.log.view();
        let open = view.recovery_keys_of(&self.alice.id);
        let code = self.codes.iter().find(|c| open.contains(&c.public()));
        let code = code.expect("a code is left").duplicate();
        self.recover(code, &[key(90)], &view.heads())
    }

    fn devices(&self, v: &MembershipView) -> Vec<PublicKey> {
        let mut out: Vec<_> = v.devices_of(&self.alice.id).iter().map(|d| d.0).collect();
        out.sort();
        out
    }
}

fn config() -> ProptestConfig {
    let cases = std::env::var("PROPTEST_CASES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(48);
    ProptestConfig {
        cases,
        ..ProptestConfig::default()
    }
}

fn steps(n: usize) -> impl Strategy<Value = Vec<Op>> {
    proptest::collection::vec(step(), 0..n)
}

proptest! {
    #![proptest_config(config())]

    /// G4: whoever holds the same entries agrees, whatever order they came
    /// in, now and about every point before.
    #[test]
    fn g4_with_codes_the_order_never_matters(
        ops in steps(30),
        prio in proptest::collection::vec(any::<u32>(), 1..64),
    ) {
        let p = play(&ops);
        let a = p.log.view();
        let b = MembershipView::build(shuffled(&p.log.entries, &prio)).expect("builds");
        prop_assert_eq!(p.devices(&a), p.devices(&b));
        prop_assert_eq!(a.state(), b.state());
        for e in &p.log.entries {
            let id = e.id();
            prop_assert_eq!(a.verdict(&id), b.verdict(&id));
            let at = |v: &MembershipView| {
                let set = v.closure(&[id]);
                v.identities().devices_in(v.graph(), &p.alice.id, &set)
            };
            prop_assert_eq!(at(&a), at(&b));
        }
    }

    /// G3: after a recovery no device of before is valid, nor any that one
    /// of them added, and nothing they signed counts but what was kept.
    #[test]
    fn g3_after_a_recovery_no_old_device_is_valid(ops in steps(30)) {
        let p = play(&ops);
        let view = p.log.view();
        let last = view.recoveries_of(&p.alice.id);
        if last.is_empty() {
            return Ok(());
        }
        let g = view.graph();
        let kept = view.closure(&last);
        for old in OLD {
            prop_assert!(!p.devices(&view).contains(&key(old).public()));
        }
        for e in &p.log.entries {
            let old = OLD.iter().any(|d| key(*d).public() == e.entry().device);
            if e.entry().author == p.alice.id && old && view.is_effective(&e.id()) {
                prop_assert!(kept.contains(g.idx(&e.id()).expect("in the graph")));
            }
        }
    }

    /// G1 and G2: whatever her devices signed, the code that hasn't been
    /// used gets the account back for exactly the device it names, and
    /// nothing her devices sign afterwards changes that.
    #[test]
    fn g1_the_code_always_wins(ops in steps(24), more in steps(16)) {
        let mut p = play(&ops);
        let new = key(90);
        p.recover_now();
        prop_assert_eq!(p.devices(&p.log.view()), [new.public()]);
        p.go_on(&by_old_devices(more));
        prop_assert_eq!(p.devices(&p.log.view()), [new.public()]);
    }

    /// The guarantee behind finding 1: a recovery that has seen what there
    /// is changes no role, ban or channel and no verdict on anything, and
    /// old devices change nothing afterwards either, however they date it.
    #[test]
    fn a_recovery_changes_nothing_but_devices(ops in steps(30), more in steps(16)) {
        let mut p = play(&ops);
        let before = p.log.view();
        p.recover_now();
        let after = p.log.view();
        prop_assert_eq!(before.state(), after.state());
        for e in before.entries() {
            prop_assert_eq!(before.verdict(&e.id()), after.verdict(&e.id()));
        }
        p.go_on(&by_old_devices(more));
        let later = p.log.view();
        prop_assert_eq!(before.state(), later.state());
        for e in before.entries() {
            prop_assert_eq!(before.is_effective(&e.id()), later.is_effective(&e.id()));
        }
    }

    /// Why the server's door lets such entries in: what a device that is
    /// out adds never counts, whatever it hides, and doesn't keep Alice from
    /// adding the same device herself. (As long as no code was used twice,
    /// see below. The server doesn't let that happen.)
    #[test]
    fn what_a_device_that_is_out_adds_never_counts(
        ops in steps(30),
        by in 0..10usize,
        new in 0..10usize,
        seen in [any::<prop::sample::Index>(), any::<prop::sample::Index>()],
    ) {
        let mut p = play(&ops);
        let before = p.log.view();
        if before.recoveries_of(&p.alice.id).len() > 1 {
            return Ok(());
        }
        let out = with(&p.alice, any_device(by));
        prop_assume!(!before.device_valid_at(&p.alice.id, &out.key.public(), &before.heads()));
        let good = before.devices_of(&p.alice.id).first().map(|d| d.0);
        let good = (0..10).map(any_device).find(|d| Some(key(*d).public()) == good);
        let known = p.known();
        let mut cite: Vec<EntryId> = seen.iter().map(|i| *i.get(&known)).collect();
        cite.sort();
        cite.dedup();
        let device = key(any_device(new)).public();
        let add = |log: &mut Log, by: &Who, seen: &[EntryId]| {
            log.write(by, Body::DeviceAdd(DeviceChange { device }), seen)
        };
        // Whether Alice can add it, without and with that.
        let can = good.map(|g| {
            let mut log = play(&ops).log;
            let id = add(&mut log, &with(&p.alice, g), &before.heads());
            log.view().is_effective(&id)
        });
        let id = add(&mut p.log, &out, &cite);
        let after = p.log.view();
        prop_assert!(!after.is_effective(&id));
        prop_assert_eq!(before.state(), after.state());
        prop_assert_eq!(before.devices_of(&p.alice.id), after.devices_of(&p.alice.id));
        if let Some(g) = good {
            let id = add(&mut p.log, &with(&p.alice, g), &after.heads());
            prop_assert_eq!(Some(p.log.view().is_effective(&id)), can);
        }
    }

    /// What the server's door rests on: a removal of a device that would
    /// void nothing by its own account ([`MembershipView::voided_by_removal`])
    /// voids nothing at all, whoever signed it and whatever it hides.
    #[test]
    fn a_removal_that_has_seen_everything_undoes_nothing(
        ops in steps(30),
        by in 0..10usize,
        gone in 0..10usize,
        seen in [any::<prop::sample::Index>(), any::<prop::sample::Index>()],
    ) {
        let mut p = play(&ops);
        let before = p.log.view();
        let device = key(any_device(gone)).public();
        // As little as it can cite, and something at random.
        let mut cite: Vec<EntryId> = before
            .entries()
            .iter()
            .enumerate()
            .filter(|(n, e)| e.entry().device == device && before.can_count(*n))
            .map(|(_, e)| e.id())
            .collect();
        let known = p.known();
        cite.extend(seen.iter().map(|i| *i.get(&known)));
        cite.sort();
        cite.dedup();
        let by = with(&p.alice, any_device(by));
        p.log.write(&by, Body::DeviceRemove(DeviceChange { device }), &cite);
        let e = p.log.entries.last().expect("just written");
        prop_assert_eq!(before.voided_by_removal(e), vec![]);
        let after = p.log.view();
        prop_assert_eq!(before.state(), after.state());
        for e in before.entries() {
            prop_assert_eq!(before.is_effective(&e.id()), after.is_effective(&e.id()));
        }
    }
}

/// What Alice's old devices, and only they, do.
fn by_old_devices(ops: Vec<Op>) -> Vec<Op> {
    let old = |o: &Op| matches!(o, Op::Device { by, .. } | Op::Act { by, .. } if *by < OLD.len());
    ops.into_iter().filter(old).collect()
}

/// The histories above do get to what they are about.
#[test]
fn random_histories_with_codes_reach_the_hard_cases() {
    use proptest::strategy::ValueTree;
    use proptest::test_runner::TestRunner;

    let mut runner = TestRunner::deterministic();
    let mut got = [0; 7];
    for _ in 0..300 {
        let ops = steps(30)
            .new_tree(&mut runner)
            .expect("generates")
            .current();
        let p = play(&ops);
        let view = p.log.view();
        let ids = view.identities();
        got[0] += u32::from(view.recoveries_of(&p.alice.id).len() > 1);
        got[1] += u32::from(
            p.devices(&view).len() > 1
                && ids
                    .recoveries_in(&p.alice.id, &view.closure(&view.heads()))
                    .len()
                    == 1,
        );
        for n in 0..view.graph().len() {
            let Some(Label::Out(why)) = ids.label(n) else {
                continue;
            };
            match (ids.op(n), why) {
                (Some(IdOp::Recover { .. }), IdReason::RecoveryKeyUsed) => got[2] += 1,
                (Some(IdOp::Recover { .. }), IdReason::Overruled) => got[3] += 1,
                (Some(IdOp::Remove { .. }), IdReason::Overruled) => got[4] += 1,
                (Some(IdOp::Add { .. }), IdReason::Overruled) => got[5] += 1,
                (_, IdReason::SignerNotValid) => got[6] += 1,
                _ => {}
            }
        }
    }
    // No recovery that names devices is ever left out by another one: who
    // has seen it keeps it, and who hasn't doesn't replace it.
    assert_eq!(got[3], 0);
    got[3] = 20;
    assert!(got.iter().all(|n| *n >= 20), "{got:?}");
}
