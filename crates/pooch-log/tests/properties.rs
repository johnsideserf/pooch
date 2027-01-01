//! Property tests over random concurrent histories (authority actions plus
//! chat), delivered in random orders:
//!
//! - every replica ends with the same statuses, membership state, display
//!   orders and channel views, whatever order entries arrive in;
//! - display order is a deterministic linear extension of the DAG;
//! - timestamps never change authority: replaying the same history with
//!   random `ts` values gives the same verdicts and the same membership.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::collections::HashMap;

use common::*;
use pooch_auth::{CommunityState, Reason};
use pooch_log::{CommunityStore, EntryStatus, Invalid, StatementChange};
use pooch_wire::body::*;
use pooch_wire::statement::{HeadsStatement, LogHeads, StatementDelta};
use pooch_wire::{EntryId, IdentityId};
use proptest::prelude::*;
use proptest::strategy::ValueTree;
use proptest::test_runner::{FileFailurePersistence, TestRunner};

#[derive(Clone, Debug)]
enum Op {
    /// Replica `r`: actor `a` does a membership action on target `t`.
    Act {
        r: usize,
        a: usize,
        t: usize,
        action: u8,
    },
    /// Replica `r`: actor `a` posts a message.
    Say { r: usize, a: usize },
    /// Replica `r`: actor `a` edits the last message the replica knows.
    Edit { r: usize, a: usize },
    /// Replica `r`: actor `a` reacts to the last message the replica knows.
    React { r: usize, a: usize, on: bool },
    /// Replica `r` learns everything replica `s` knows.
    Merge { r: usize, s: usize },
    /// Spike 8: replica 0 is the sequencer (run by the owner, as with no
    /// server) and signs a heads statement of what it knows.
    State,
    /// Spike 8: the sequencer learns everything and states it (a heal).
    Heal,
}

fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        5 => (0..3usize, 0..5usize, 0..5usize, 0..7u8)
            .prop_map(|(r, a, t, action)| Op::Act { r, a, t, action }),
        3 => (0..3usize, 0..5usize).prop_map(|(r, a)| Op::Say { r, a }),
        1 => (0..3usize, 0..5usize).prop_map(|(r, a)| Op::Edit { r, a }),
        1 => (0..3usize, 0..5usize, any::<bool>()).prop_map(|(r, a, on)| Op::React { r, a, on }),
        2 => (0..3usize, 0..3usize).prop_map(|(r, s)| Op::Merge { r, s }),
        2 => Just(Op::State),
        1 => Just(Op::Heal),
    ]
}

#[derive(Clone, Default)]
struct Replica {
    membership: Vec<EntryId>,
    channel: Vec<EntryId>,
    /// The newest message this replica knows, as (op index, entry ID). It
    /// is chosen by op index, never by entry ID: IDs hash `ts`, and the
    /// same ops must build the same history under any timestamps.
    last_msg: Option<(usize, EntryId)>,
}

fn union(a: &[EntryId], b: &[EntryId]) -> Vec<EntryId> {
    let mut v: Vec<EntryId> = a.iter().chain(b).copied().collect();
    v.sort();
    v.dedup();
    v
}

/// Plays a history. Setup: owner, admins alice and bob, mod carol, member
/// dave, one channel. Then three replicas act and merge. With `ts`, every
/// entry after setup takes its timestamp from that list.
fn play(ops: &[Op], ts: Option<Vec<u64>>) -> (World, EntryId) {
    let (mut w, owner, alice, bob, carol, ch) = community();
    let dave = w.identity(40, &[ch]);
    let d1 = w.add(&owner, &dave, &[dave.id]);
    let setup = w.role(&owner, &carol, Role::Mod, &[d1]);
    if let Some(ts) = ts {
        w.ts_plan = ts;
    }
    let people = [owner, alice, bob, carol, dave];
    let mut reps = vec![
        Replica {
            membership: vec![setup],
            ..Replica::default()
        };
        3
    ];

    for (i, op) in ops.iter().enumerate() {
        match *op {
            Op::State | Op::Heal => {
                if matches!(op, Op::Heal) {
                    for s in 1..reps.len() {
                        let other = reps[s].clone();
                        let me = &mut reps[0];
                        me.membership = union(&me.membership, &other.membership);
                        me.channel = union(&me.channel, &other.channel);
                        me.last_msg = [me.last_msg, other.last_msg]
                            .into_iter()
                            .flatten()
                            .max_by_key(|&(op_index, _)| op_index);
                    }
                }
                let rep = reps[0].clone();
                let community = w.community;
                // As a store lists them: of what it merged only those that
                // nothing else in the list builds on.
                let ends = |all: &[EntryId]| -> Vec<EntryId> {
                    let below = |h: &&EntryId| {
                        let mut others = all.iter().filter(|o| o != h);
                        !others.any(|o| w.store.is_ancestor(h, o))
                    };
                    all.iter().filter(below).copied().collect()
                };
                let (membership, channel) = (ends(&rep.membership), ends(&rep.channel));
                let mut logs = vec![(community, membership.as_slice())];
                if !channel.is_empty() {
                    logs.push((ch, channel.as_slice()));
                }
                w.statement(&people[0], &logs);
            }
            Op::Merge { r, s } => {
                let other = reps[s].clone();
                let me = &mut reps[r];
                me.membership = union(&me.membership, &other.membership);
                me.channel = union(&me.channel, &other.channel);
                // The newer of the two by creation order; either is in the
                // causal past of the merged heads.
                me.last_msg = [me.last_msg, other.last_msg]
                    .into_iter()
                    .flatten()
                    .max_by_key(|&(op_index, _)| op_index);
            }
            Op::Act { r, a, t, action } => {
                let (actor, target) = (&people[a], &people[t]);
                let parents = reps[r].membership.clone();
                let e = match action {
                    0 => w.ban(actor, target, &parents),
                    1 => w.unban(actor, target, &parents),
                    2 => w.role(actor, target, Role::Admin, &parents),
                    3 => w.role(actor, target, Role::Mod, &parents),
                    4 => w.role(actor, target, Role::Member, &parents),
                    5 => w.add(actor, target, &parents),
                    _ => w.rename(actor, ch, &format!("name-{i}"), &parents),
                };
                reps[r].membership = vec![e];
            }
            Op::Say { r, a } => {
                let rep = reps[r].clone();
                let m = w.say(
                    &people[a],
                    ch,
                    &format!("msg {i}"),
                    &rep.channel,
                    &rep.membership,
                );
                reps[r].channel = vec![m];
                reps[r].last_msg = Some((i, m));
            }
            Op::Edit { r, a } => {
                let rep = reps[r].clone();
                if let Some((_, target)) = rep.last_msg {
                    let e = w.post(
                        &people[a],
                        ch,
                        Body::Edit(Edit {
                            target,
                            text: format!("edit {i}"),
                        }),
                        &rep.channel,
                        &rep.membership,
                    );
                    reps[r].channel = vec![e];
                }
            }
            Op::React { r, a, on } => {
                let rep = reps[r].clone();
                if let Some((_, target)) = rep.last_msg {
                    let e = w.post(
                        &people[a],
                        ch,
                        Body::React(React {
                            target,
                            emoji: "👍".into(),
                            on,
                        }),
                        &rep.channel,
                        &rep.membership,
                    );
                    reps[r].channel = vec![e];
                }
            }
        }
    }
    (w, ch)
}

/// Everything a replica shows, for comparison.
fn snapshot(store: &CommunityStore, w: &World, ch: EntryId) -> String {
    format!(
        "{:?}\n{:?}\n{:?}\n{:?}\n{:?}",
        all_statuses(store, &w.entries),
        store.membership().state(),
        store.display_order(&w.community),
        store.display_order(&ch),
        store.channel_view(&ch),
    )
}

/// A status with entry IDs stripped.
fn shape(s: &EntryStatus) -> String {
    match s {
        EntryStatus::Invalid(Invalid::Membership(Reason::ConcurrentRemoval(_))) => {
            "invalid: concurrent removal".into()
        }
        EntryStatus::Invalid(Invalid::Membership(Reason::Outranked(_))) => {
            "invalid: outranked".into()
        }
        other => format!("{other:?}"),
    }
}

/// Like [`shape`], but an entry knocked out by a concurrent entry is just
/// "attacked": when several concurrent entries knock it out, the reason
/// names the one with the lowest entry ID, and IDs change with `ts`. The
/// verdict itself must not.
fn verdict_shape(s: &EntryStatus) -> String {
    match s {
        EntryStatus::Invalid(Invalid::Membership(
            Reason::ConcurrentRemoval(_) | Reason::Outranked(_),
        )) => "invalid: knocked out by a concurrent entry".into(),
        other => shape(other),
    }
}

/// The parts of the state that must not depend on timestamps (channel
/// names are last-writer-wins by entry ID, so they may).
fn authority(st: &CommunityState) -> String {
    let mut pending: Vec<(IdentityId, IdentityId)> =
        st.pending.iter().map(|p| (p.by, p.target)).collect();
    pending.sort();
    format!(
        "{:?} {:?} {:?}",
        st.members,
        pending,
        st.channels.keys().collect::<Vec<_>>()
    )
}

/// Replaces every occurrence of `from` in `bytes` with `to` (same length).
fn replace_all(bytes: &mut [u8], from: &[u8; 32], to: &[u8; 32]) {
    let mut i = 0;
    while i + 32 <= bytes.len() {
        if &bytes[i..i + 32] == from {
            bytes[i..i + 32].copy_from_slice(to);
            i += 32;
        } else {
            i += 1;
        }
    }
}

/// Checks that two plays are the same history, up to entry IDs (which hash
/// `ts`, so they differ between plays): entry by entry the same kind,
/// author, device and seq, and the same parents, auth_heads and body once
/// `a`'s entry IDs are renamed to `b`'s. Without this, a generator that
/// picks something by entry ID would make the plays diverge and the
/// verdict comparison below would blame the library.
fn same_history(a: &World, b: &World) -> Result<(), String> {
    if a.entries.len() != b.entries.len() {
        return Err(format!(
            "plays differ in length: {} vs {}",
            a.entries.len(),
            b.entries.len()
        ));
    }
    let rename: HashMap<EntryId, EntryId> = a
        .entries
        .iter()
        .zip(&b.entries)
        .map(|(x, y)| (x.id(), y.id()))
        .collect();
    let id = |i: &EntryId| rename.get(i).copied().unwrap_or(*i);
    let ids = |list: &[EntryId]| {
        let mut v: Vec<EntryId> = list.iter().map(id).collect();
        v.sort();
        v
    };
    for (n, (x, y)) in a.entries.iter().zip(&b.entries).enumerate() {
        let (fx, fy) = (x.entry(), y.entry());
        let mut body = fx.body.clone();
        for (from, to) in &rename {
            replace_all(&mut body, &from.0, &to.0);
        }
        let same = fx.kind == fy.kind
            && id(&fx.author) == fy.author
            && fx.device == fy.device
            && fx.seq == fy.seq
            && ids(&fx.parents) == fy.parents
            && ids(&fx.auth_heads) == fy.auth_heads
            && body == fy.body;
        if !same {
            return Err(format!(
                "entry {n} ({:?}) is not the same entry in both plays",
                fx.kind
            ));
        }
    }
    Ok(())
}

/// The "timestamps never change authority" check for one history: replay
/// `ops` with the harness clock and with `ts`, confirm it is the same
/// history, then compare every verdict and the membership state.
fn check_ts_independence(ops: &[Op], ts: Vec<u64>) -> Result<(), String> {
    let (a, _) = play(ops, None);
    let (b, _) = play(ops, Some(ts));
    same_history(&a, &b)?;
    for (n, (ea, eb)) in a.entries.iter().zip(&b.entries).enumerate() {
        let sa = verdict_shape(&a.store.status(&ea.id()).expect("stored"));
        let sb = verdict_shape(&b.store.status(&eb.id()).expect("stored"));
        if sa != sb {
            return Err(format!(
                "entry {n} ({:?}): {sa} with the harness clock, {sb} with planned ts",
                ea.entry().kind
            ));
        }
    }
    let (sa, sb) = (
        authority(&a.store.membership().state()),
        authority(&b.store.membership().state()),
    );
    if sa != sb {
        return Err(format!("membership differs:\n{sa}\n{sb}"));
    }
    Ok(())
}

/// Proptest settings for this file: `default_cases` unless the
/// `PROPTEST_CASES` environment variable says otherwise, and failures saved
/// in `crates/pooch-log/proptest-regressions/properties.txt` (cargo runs
/// tests from the package root). The default `SourceParallel` location
/// looks for a `lib.rs` next to the test file, which integration tests do
/// not have.
fn config(default_cases: u32) -> ProptestConfig {
    let cases = std::env::var("PROPTEST_CASES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default_cases);
    ProptestConfig {
        cases,
        failure_persistence: Some(Box::new(FileFailurePersistence::Direct(
            "proptest-regressions/properties.txt",
        ))),
        ..ProptestConfig::default()
    }
}

proptest! {
    #![proptest_config(config(40))]

    /// Who may do what is worked out when somebody asks. Whether that is
    /// after every entry, as it used to be, or once at the end: the same
    /// verdicts.
    #[test]
    fn it_doesnt_matter_when_it_is_worked_out(
        ops in proptest::collection::vec(op(), 1..28),
        asked in proptest::collection::vec(any::<bool>(), 1..10),
    ) {
        let (w, ch) = play(&ops, None);
        let build = |ask: &dyn Fn(usize) -> bool| {
            let mut s = CommunityStore::new(w.entries[0].bytes()).unwrap();
            for (n, e) in w.entries.iter().enumerate().skip(1) {
                s.insert(e.bytes()).unwrap();
                if ask(n) {
                    s.membership();
                }
            }
            for st in &w.all_statements {
                s.add_statement(st.clone());
            }
            snapshot(&s, &w, ch)
        };
        let old = build(&|_| true);
        prop_assert_eq!(&build(&|_| false), &old);
        prop_assert_eq!(&build(&|n| asked[n % asked.len()]), &old);
    }

    #[test]
    fn replicas_converge_for_any_delivery_order(
        ops in proptest::collection::vec(op(), 1..28),
        prio_a in proptest::collection::vec(any::<u32>(), 1..80),
        prio_b in proptest::collection::vec(any::<u32>(), 1..80),
    ) {
        let (w, ch) = play(&ops, None);
        let want = snapshot(&w.store, &w, ch);
        for prio in [&prio_a, &prio_b] {
            // Spike 8: statements arrive mixed in with the entries, in any
            // order too.
            let store = deliver_mixed(&w.entries[0], &w.entries, &w.all_statements, prio);
            prop_assert_eq!(&snapshot(&store, &w, ch), &want);
        }
    }

    /// A statement that comes as what differs from an earlier one, over the
    /// network and from disk, anchors exactly as it does whole: the same
    /// statuses, sides of every cut-off, statements kept and forks.
    #[test]
    fn statements_in_parts_anchor_as_whole_ones_do(
        ops in proptest::collection::vec(op(), 1..28),
        prio in proptest::collection::vec(any::<u32>(), 1..80),
        on in proptest::collection::vec(any::<prop::sample::Index>(), 1..20),
        fork in proptest::option::of(any::<(prop::sample::Index, bool)>()),
    ) {
        let (w, ch) = play(&ops, None);
        let mut whole = w.all_statements.clone();
        if let Some((at, same_seq)) = fork && !whole.is_empty() {
            // The owner signs one that contradicts another.
            let s = &whole[at.index(whole.len())];
            let logs = s.logs.iter().take(1).map(|l| (**l).clone()).collect();
            let seq = if same_seq { s.seq } else { 1_000 };
            let key = pooch_crypto::SigningKey::from_seed([1; 32]);
            prop_assert_eq!(key.public(), s.device);
            let f = HeadsStatement::sign(&key, w.community, s.signer, seq, s.prev, logs);
            whole.push(f);
        }
        let mut read: Vec<HeadsStatement> = Vec::new();
        for (n, s) in whole.iter().enumerate() {
            let base = (n > 0).then(|| &read[on[n % on.len()].index(n)]);
            let bytes = StatementDelta::new(s, base).encode();
            let d = StatementDelta::decode(&bytes).unwrap();
            let base = d.base().and_then(|b| read.iter().find(|s| s.id() == b));
            read.push(d.on(base).expect("the same list"));
        }
        prop_assert_eq!(&read, &whole);

        let genesis = &w.entries[0];
        let all = |s: &CommunityStore| {
            let mut sides = Vec::new();
            for y in &w.entries {
                for e in &w.entries {
                    sides.push(s.anchor_side(&y.id(), &e.id()));
                }
            }
            (snapshot(s, &w, ch), sides, s.statement_forks())
        };
        let old = all(&deliver_mixed(genesis, &w.entries, &whole, &prio));
        let mut store = deliver_in_order(genesis, &w.entries);
        store.enable_statement_journal();
        for s in read {
            store.add_statement(s);
        }
        let new = all(&store);
        store.check_tally();
        prop_assert_eq!(&new.0, &old.0);
        prop_assert_eq!(&new.1, &old.1);
        prop_assert_eq!(new.2.len(), old.2.len());

        // Off the disk again, in any order.
        let mut disk: HashMap<_, Vec<u8>> = HashMap::new();
        let forks = store.statement_forks();
        for c in store.take_statement_changes() {
            match c {
                StatementChange::Forked(c) if forks.iter().any(|f| f.chain == c) => continue,
                StatementChange::Keep(d) => disk.insert(d.id(), d.encode()),
                StatementChange::Drop(id) => disk.remove(&id),
                other => panic!("nothing had to go: {other:?}"),
            };
        }
        let kept = disk.values().map(|b| StatementDelta::decode(b).unwrap());
        let mut again = deliver_in_order(genesis, &w.entries);
        again.restore_statements(kept.collect());
        prop_assert_eq!(again.statement_ids(), store.statement_ids());
        prop_assert_eq!(&all(&again).0, &old.0);
        prop_assert_eq!(&all(&again).1, &old.1);
    }

    /// What a statement says about a mailbox changes nothing in a channel,
    /// also if it is nonsense.
    #[test]
    fn a_mailbox_changes_no_verdict(
        ops in proptest::collection::vec(op(), 1..28),
        prio in proptest::collection::vec(any::<u32>(), 1..80),
        said in proptest::collection::vec(any::<([u8; 32], Option<[u8; 32]>)>(), 1..20),
    ) {
        let (w, ch) = play(&ops, None);
        let owner = pooch_crypto::SigningKey::from_seed([1; 32]);
        let mut with: Vec<HeadsStatement> = Vec::new();
        for (n, s) in w.all_statements.iter().enumerate() {
            let (mail, step) = said[n % said.len()];
            let prev = s.prev.and_then(|_| with.last().map(HeadsStatement::id));
            let logs = s.logs.iter().map(|l| (**l).clone()).collect();
            let at = (s.seq, prev, step.map(pooch_wire::Hash));
            let mail = pooch_wire::Hash(mail);
            with.push(HeadsStatement::sign_with_mail(
                &owner, w.community, s.signer, at, mail, logs,
            ));
        }
        let all = |stated: &[HeadsStatement]| {
            let s = deliver_mixed(&w.entries[0], &w.entries, stated, &prio);
            let mut sides = Vec::new();
            for y in &w.entries {
                for e in &w.entries {
                    sides.push(s.anchor_side(&y.id(), &e.id()));
                }
            }
            (snapshot(&s, &w, ch), sides, s.statement_forks().len())
        };
        prop_assert_eq!(all(&with), all(&w.all_statements));
    }

    /// Whoever states what its store has, after any entry of any history
    /// and in whatever order they came, is never refused, by nobody.
    #[test]
    fn an_honest_statement_is_never_refused(
        ops in proptest::collection::vec(op(), 1..28),
        prio in proptest::collection::vec(any::<u32>(), 1..80),
    ) {
        let (w, _ch) = play(&ops, None);
        let c = w.community;
        let owner = pooch_crypto::SigningKey::from_seed([1; 32]);
        let mut left: Vec<_> = w.entries.iter().skip(1).enumerate().collect();
        left.sort_by_key(|(n, _)| prio[n % prio.len()]);
        let mut store = CommunityStore::new(w.entries[0].bytes()).unwrap();
        let mut stated: Vec<HeadsStatement> = Vec::new();
        for (_, e) in left {
            // (An entry waits for its parents: then nothing changes.)
            let _ = store.insert(e.bytes());
            let mut logs = Vec::new();
            let mine = store.content_logs().into_iter().map(|l| l.id(c));
            for log in std::iter::once(c).chain(mine) {
                let heads = store.heads(&log);
                logs.push(LogHeads { log, heads });
            }
            let last = stated.last();
            let seq = stated.len() as u64 + 1;
            let prev = last.map(HeadsStatement::id);
            let s = HeadsStatement::sign(&owner, c, c, seq, prev, logs);
            store.add_statement(s.clone());
            stated.push(s);
        }
        prop_assert_eq!(store.statement_forks(), []);
        let late = deliver_mixed(&w.entries[0], &w.entries, &stated, &prio);
        prop_assert_eq!(late.statement_forks(), []);
    }

    #[test]
    fn display_order_is_a_linear_extension(ops in proptest::collection::vec(op(), 1..28)) {
        let (w, ch) = play(&ops, None);
        for log in [w.community, ch] {
            let order = w.store.display_order(&log).unwrap_or_default();
            for (pos, id) in order.iter().enumerate() {
                let e = w.store.get(id).unwrap();
                for p in &e.entry().parents {
                    let ppos = order.iter().position(|x| x == p).unwrap();
                    prop_assert!(ppos < pos, "parent after child");
                }
            }
        }
    }

    #[test]
    fn timestamps_never_change_authority(
        ops in proptest::collection::vec(op(), 1..28),
        ts in proptest::collection::vec(0u64..4_000_000_000_000, 1..40),
    ) {
        check_ts_independence(&ops, ts).map_err(TestCaseError::fail)?;
    }
}

/// Regression: proptest's minimal failing case for
/// `timestamps_never_change_authority`. Alice (replica 2) and the owner
/// (replica 1) post concurrently, replica 2 merges, and the owner edits
/// "the last message". The generator used to pick that message by entry
/// ID; IDs hash `ts`, so with one clock the owner edited their own message
/// (valid) and with the other alice's (invalid: not the author). It now
/// picks by creation order, so both plays edit the owner's message.
#[test]
fn regression_concurrent_posts_then_edit_under_planned_ts() {
    let ops = [
        Op::Say { r: 2, a: 1 },
        Op::Say { r: 1, a: 0 },
        Op::Merge { r: 2, s: 1 },
        Op::Edit { r: 2, a: 0 },
    ];
    let ts = vec![629_606_907_712, 1_265_535_375_320, 150_548_789];
    check_ts_independence(&ops, ts.clone()).unwrap();
    for plan in [None, Some(ts)] {
        let (w, _) = play(&ops, plan);
        let edit = w.entries.last().unwrap();
        assert_eq!(edit.entry().kind, pooch_wire::Kind::EDIT);
        assert_eq!(w.store.status(&edit.id()), Some(EntryStatus::Valid));
    }
}

/// The generator must actually reach the interesting cases, or the
/// properties above prove little. Plays a fixed set of random histories and
/// checks each kind of outcome shows up.
#[test]
fn generated_histories_cover_the_interesting_cases() {
    let mut runner = TestRunner::deterministic();
    let strategy = proptest::collection::vec(op(), 20..28);
    let mut seen: Vec<String> = Vec::new();
    for _ in 0..400 {
        let ops = strategy.new_tree(&mut runner).unwrap().current();
        let (w, _) = play(&ops, None);
        for e in &w.entries {
            let s = shape(&w.store.status(&e.id()).unwrap());
            if !seen.contains(&s) {
                seen.push(s);
            }
        }
    }
    let has = |needle: &str| seen.iter().any(|s| s.contains(needle));
    for needle in [
        "Valid",
        "Contested",
        "concurrent removal",
        "outranked",
        "Flagged",
        "InsufficientRank",
        "NotAMember",
        "NotAuthor",
        // Spike 8.
        "Pending",
        "SeenAfter",
    ] {
        assert!(
            has(needle),
            "no generated history produced {needle}: {seen:?}"
        );
    }
}
