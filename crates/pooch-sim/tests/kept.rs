//! What an engine keeps of the key log ([`pooch_group::kept`]) must always
//! be what the log says. One test for each thing that it depends on, and
//! random histories. All of them compare with the slow way, which reads the
//! whole log each time.

#![allow(clippy::unwrap_used)]

use std::collections::BTreeSet;

use pooch_group::blob::MOST_BYTES;
use pooch_group::chain::KeyLog;
use pooch_group::kept::{Kept, difference};
use pooch_group::roster::sequencers;
use pooch_log::CommunityStore;
use pooch_sim::{Author, SeedGuard, T0, key_from, seeds};
use pooch_transport_mem::SimRng;
use pooch_wire::body::{
    Ban, Blob, Body, HistoryGrant, KeyBlob, KeyPackageBody, MemberAdd, MlsCommit, MlsOrder, Role,
    RoleSet, Unban,
};
use pooch_wire::{EntryId, Hash, SignedEntry};

const GROUP: Hash = Hash([7; 32]);

/// The owner, Bob, Ann and Zed. Bob is an admin at first, and Zed isn't in
/// the community.
struct Town {
    store: CommunityStore,
    people: Vec<Author>,
    applied: BTreeSet<EntryId>,
    kept: Kept,
}

const OWNER: usize = 0;
const BOB: usize = 1;
const ANN: usize = 2;
const ZED: usize = 3;

impl Town {
    fn new() -> Town {
        let (owner, genesis) = Author::found(key_from("kept/owner"), "pack", T0);
        let store = CommunityStore::new(genesis.bytes()).unwrap();
        let mut t = Town {
            store,
            people: vec![owner],
            applied: BTreeSet::new(),
            kept: Kept::default(),
        };
        let c = t.store.community();
        for name in ["bob", "ann", "zed"] {
            let key = key_from(&format!("kept/{name}"));
            let heads = t.store.heads(&c);
            let (who, e) = Author::new_identity(key, c, &heads, None, T0);
            t.store.insert_signed(e).unwrap();
            t.people.push(who);
        }
        t.add(OWNER, BOB);
        t.add(OWNER, ANN);
        t.role(BOB, Role::Admin);
        t.check();
        t
    }

    fn member(&mut self, by: usize, body: &Body) -> EntryId {
        let e = self.people[by].membership(&self.store, body, T0);
        self.store.insert_signed(e).unwrap().id
    }

    fn add(&mut self, by: usize, who: usize) {
        let identity = self.people[who].id();
        self.member(by, &Body::MemberAdd(MemberAdd { identity }));
    }

    fn role(&mut self, who: usize, role: Role) {
        let target = self.people[who].id();
        self.member(OWNER, &Body::RoleSet(RoleSet { target, role }));
    }

    fn says(&mut self, by: usize, body: &Body) -> EntryId {
        let e = self.people[by].key_entry(&self.store, body, T0);
        self.store.insert_signed(e).unwrap().id
    }

    fn orders(&mut self, by: usize, commit: EntryId) -> EntryId {
        self.says(by, &order(commit))
    }

    /// What is kept, after looking at the log again. Panics if it is wrong.
    fn check(&mut self) -> KeyLog {
        let view = self.store.membership();
        let seqs = sequencers(view, &view.state());
        let right = KeyLog::read_for(&self.store, &seqs, &self.applied);
        let kept = self.kept.read(&self.store, &seqs, self.applied.iter());
        assert_eq!(difference(kept, &right), None);
        assert_eq!(*kept, right);
        right
    }

    /// Does `what`, which has to change what the log says.
    fn changed_by<T>(&mut self, what: impl FnOnce(&mut Town) -> T) -> T {
        let before = self.check();
        let out = what(self);
        assert_ne!(self.check(), before, "nothing changed: no test");
        out
    }

    fn lists(&mut self, c: EntryId) -> bool {
        self.check().commits.contains_key(&c)
    }
}

/// A Commit for a slot of its own.
fn commit(n: u8) -> Body {
    with(Blob::Inline(vec![n]), None)
}

fn with(commit: Blob, welcome: Option<Blob>) -> Body {
    Body::MlsCommit(MlsCommit {
        group: GROUP,
        epoch: 3,
        prev: None,
        commit,
        welcome,
    })
}

fn order(commit: EntryId) -> Body {
    Body::MlsOrder(MlsOrder {
        group: GROUP,
        epoch: 3,
        commit,
    })
}

fn package(n: u8) -> Body {
    Body::KeyPackage(KeyPackageBody {
        key_package: vec![n],
    })
}

fn grant(t: &Town, n: u8) -> Body {
    Body::HistoryGrant(HistoryGrant {
        group: GROUP,
        device: t.people[ANN].key().public(),
        key_package: Hash([n; 32]),
        kem_output: vec![n],
        ciphertext: vec![n],
    })
}

fn blob(n: u8) -> KeyBlob {
    KeyBlob { data: vec![n; 9] }
}

#[test]
fn new_entries_are_seen() {
    let mut t = Town::new();
    t.changed_by(|t| t.says(ANN, &package(1)));
    t.changed_by(|t| t.says(ANN, &package(2)));
    let c = t.changed_by(|t| t.says(ANN, &commit(1)));
    t.changed_by(|t| t.says(BOB, &commit(2)));
    t.changed_by(|t| t.orders(BOB, c));
    t.changed_by(|t| t.orders(OWNER, c));
    let g = grant(&t, 1);
    t.changed_by(|t| t.says(OWNER, &g));
}

/// Zed isn't in the community, and his Commit counts once it is ordered,
/// whichever of the two comes first.
#[test]
fn an_order_makes_a_commit_count() {
    let mut t = Town::new();
    let c = t.says(ZED, &commit(1));
    assert!(!t.lists(c));
    // (Ann has no say in that.)
    t.orders(ANN, c);
    assert!(!t.lists(c));
    t.changed_by(|t| t.orders(BOB, c));
    assert!(t.lists(c));

    let store = t.store.clone();
    let late = t.people[ZED].key_entry(&store, &commit(2), T0);
    t.changed_by(|t| t.orders(BOB, late.id()));
    t.changed_by(|t| t.store.insert_signed(late.clone()).unwrap());
    assert!(t.lists(late.id()));
}

/// A large Commit comes in pieces. It counts once the last is there,
/// whoever it is by.
#[test]
fn a_late_piece_completes_a_commit() {
    for (by, piece_by) in [(ANN, ANN), (ANN, ZED), (ZED, ZED)] {
        let mut t = Town::new();
        let parts = |n: &[u8]| Blob::Parts(n.iter().map(|n| blob(*n).address()).collect());
        let c = t.says(by, &with(parts(&[1, 2]), Some(parts(&[3, 1]))));
        if by == ZED {
            t.orders(BOB, c);
        }
        for n in [2, 1] {
            t.says(piece_by, &Body::KeyBlob(blob(n)));
            assert!(!t.lists(c));
        }
        t.changed_by(|t| t.says(piece_by, &Body::KeyBlob(blob(3))));
        let log = t.check();
        let commit = log.commits[&c].commit.read(&t.store).unwrap();
        assert_eq!(commit, [[1; 9], [2; 9]].concat());
        let welcome = log.commits[&c].welcome.as_ref().unwrap();
        assert_eq!(welcome.read(&t.store).unwrap(), [[3; 9], [1; 9]].concat());
        // Another with the same pieces needs nothing more.
        let other = t.says(ANN, &with(parts(&[3]), None));
        assert!(t.lists(other));
    }
}

/// A piece of 20 kB that is like no other.
fn large(n: u64) -> KeyBlob {
    let mut data = vec![7; 20_000];
    data[..8].copy_from_slice(&n.to_le_bytes());
    KeyBlob { data }
}

/// A Commit of a few kB can name one piece hundreds of times, and would
/// have 16 MB once put together. Nobody does that before looking at it. One
/// that is larger is none.
#[test]
fn a_piece_named_again_and_again_takes_no_room() {
    let mut t = Town::new();
    let one = large(1);
    let size = one.data.len();
    let names = |n: usize| Blob::Parts(vec![one.address(); n]);
    let most = MOST_BYTES / size;
    t.says(ANN, &Body::KeyBlob(one.clone()));
    let mut fit = Vec::new();
    for _ in 0..10 {
        fit.push(t.says(ANN, &with(names(most), None)));
    }
    fit.push(t.says(ANN, &with(names(most - 9), Some(names(9)))));
    let rest = vec![1; MOST_BYTES - most * size];
    fit.push(t.says(ANN, &with(names(most), Some(Blob::Inline(rest.clone())))));
    let more = [rest, vec![1]].concat();
    let too_large = [
        t.says(ANN, &with(names(most + 1), None)),
        t.says(ANN, &with(names(most - 9), Some(names(10)))),
        t.says(ANN, &with(names(most), Some(Blob::Inline(more)))),
    ];
    let log = t.check();
    assert!(log.held() < 1_000_000, "{} bytes", log.held());
    assert!(fit.iter().all(|c| log.commits.contains_key(c)));
    assert!(too_large.iter().all(|c| !log.commits.contains_key(c)));
    // And nobody waits for a piece of those.
    let last = &log.commits[&fit[0]].commit;
    assert_eq!(last.size(), most * size);
    assert_eq!(last.read(&t.store).unwrap(), one.data.repeat(most));
}

/// Many Commits can name the same pieces. They aren't put together before
/// somebody looks at one.
#[test]
fn commits_with_the_same_pieces_take_no_room() {
    let mut t = Town::new();
    let pieces: Vec<KeyBlob> = (0..100).map(large).collect();
    let names = Blob::Parts(pieces.iter().map(KeyBlob::address).collect());
    for p in &pieces {
        t.says(ANN, &Body::KeyBlob(p.clone()));
    }
    let mut last = None;
    for _ in 0..10 {
        let c = t.says(ANN, &with(names.clone(), None));
        assert!(t.lists(c));
        last = Some(c);
    }
    let log = t.check();
    assert!(log.held() < 1_000_000, "{} bytes", log.held());
    // To compare one it isn't put together either.
    let c = &log.commits[&last.unwrap()].commit;
    let mut whole: Vec<u8> = pieces.into_iter().flat_map(|p| p.data).collect();
    assert!(c.is(&t.store, &whole));
    for at in [0, 20_000, whole.len() - 1] {
        whole[at] ^= 1;
        assert!(!c.is(&t.store, &whole), "{at}");
        whole[at] ^= 1;
    }
    assert!(!c.is(&t.store, &whole[1..]));
    whole.push(0);
    assert!(!c.is(&t.store, &whole));
}

/// Commits that name many pieces, and the pieces come after them, in any
/// order: each Commit is decoded when it comes and when it is complete, and
/// each name is looked up twice (once more when it is waited for). The same
/// if all of it is read at once, as after every membership entry.
#[test]
fn a_late_piece_costs_each_commit_one_look() {
    const COMMITS: u64 = 20;
    const PIECES: u64 = 100;
    let piece = |n: u64| KeyBlob {
        data: n.to_le_bytes().to_vec(),
    };
    for one_by_one in [false, true] {
        for backwards in [false, true] {
            let case = format!("one by one {one_by_one}, backwards {backwards}");
            let mut t = Town::new();
            let names = Blob::Parts((0..PIECES).map(|n| piece(n).address()).collect());
            let mut last = None;
            for _ in 0..COMMITS {
                last = Some(t.says(ANN, &with(names.clone(), None)));
            }
            if one_by_one {
                t.check();
            }
            let before = t.kept.work().0;
            for n in 0..PIECES {
                let n = if backwards { PIECES - 1 - n } else { n };
                let decoded = t.kept.work().0;
                assert_eq!(decoded, before, "{case}: only the last completes");
                t.says(ANN, &Body::KeyBlob(piece(n)));
                if one_by_one {
                    t.check();
                }
            }
            assert!(t.lists(last.unwrap()));
            let (decoded, looked) = t.kept.work();
            let most = 3 * COMMITS * PIECES;
            assert!(decoded <= 2 * COMMITS, "{case}: {decoded} decoded");
            assert!(looked <= most, "{case}: {looked} names");
            t.role(BOB, Role::Mod);
            t.check();
            let again = t.kept.work();
            let (decoded, looked) = (again.0 - decoded, again.1 - looked);
            assert!(decoded <= COMMITS, "{case}, again: {decoded} decoded");
            assert!(looked <= COMMITS * PIECES, "{case}, again: {looked} names");
        }
    }
}

/// Bob let Zed in, and then the owner bans Bob as if from before. So Zed
/// never was a member, and what he wrote no longer counts.
#[test]
fn a_membership_entry_can_take_everything_back() {
    let mut t = Town::new();
    let c = t.store.community();
    let before = t.store.heads(&c);
    t.add(BOB, ZED);
    let zeds = t.says(ZED, &commit(1));
    t.says(ZED, &package(1));
    assert!(t.lists(zeds));
    let target = t.people[BOB].id();
    let ban = Body::Ban(Ban {
        target,
        reason: None,
    });
    let ban = t.people[OWNER].sign(c, c, &ban, &before, &[], T0);
    t.changed_by(|t| t.store.insert_signed(ban).unwrap());
    assert!(!t.lists(zeds));
}

/// Who may order is a question of the membership log too.
#[test]
fn whoever_may_order_can_change() {
    let mut t = Town::new();
    let c = t.says(ZED, &commit(1));
    t.orders(BOB, c);
    assert!(t.lists(c));
    t.changed_by(|t| t.role(BOB, Role::Member));
    assert!(!t.lists(c));
    t.changed_by(|t| t.role(BOB, Role::Admin));
    assert!(t.lists(c));
}

/// An app that lost its log fills another store. And two copies of a store
/// go on with other entries each, so both have as many.
#[test]
fn another_store_is_read_anew() {
    let mut t = Town::new();
    t.says(ANN, &package(1));
    let mut other = t.store.clone();
    let a = t.says(ANN, &commit(1));
    let b = t.people[ANN].key_entry(&other, &commit(2), T0);
    other.insert_signed(b.clone()).unwrap();
    let as_many = |s: &CommunityStore| (s.grown().1, s.grown().2);
    assert_eq!(as_many(&t.store), as_many(&other));
    assert!(t.lists(a));
    t.changed_by(|t| std::mem::swap(&mut t.store, &mut other));
    assert!(!t.lists(a) && t.lists(b.id()));
    t.changed_by(|t| std::mem::swap(&mut t.store, &mut other));
    assert!(t.lists(a) && !t.lists(b.id()));
}

/// What this device has applied is listed, also if its author doesn't count
/// and its order has fallen. Once it has gone back, no longer, unless it is
/// ordered again.
#[test]
fn what_was_applied_is_listed_as_long_as_it_is() {
    let mut t = Town::new();
    let c = t.says(ZED, &commit(1));
    let d = t.says(ZED, &commit(2));
    assert!(!t.lists(c));
    t.changed_by(|t| t.applied.insert(c));
    assert!(t.lists(c) && !t.lists(d));
    t.changed_by(|t| t.applied = BTreeSet::from([d]));
    assert!(!t.lists(c) && t.lists(d));
    t.changed_by(|t| t.orders(BOB, d));
    t.applied.clear();
    assert!(t.lists(d));
}

/// After a lost log a device may have applied a Commit of which a piece isn't
/// here any more. The piece brings it back only as long as it is applied.
#[test]
fn a_late_piece_of_something_applied() {
    for given_up in [false, true] {
        let mut t = Town::new();
        let parts = Blob::Parts(vec![blob(1).address()]);
        let c = t.says(ZED, &with(parts, None));
        t.applied.insert(c);
        assert!(!t.lists(c));
        if given_up {
            t.applied.clear();
            t.check();
        }
        t.says(ZED, &Body::KeyBlob(blob(1)));
        assert_eq!(t.lists(c), !given_up);
        t.applied.insert(c);
        assert!(t.lists(c));
    }
}

/// The newest of a device's key packages is the last in display order, not
/// the one that came last: after a lost log, a device may publish two that
/// don't know of each other.
#[test]
fn key_packages_are_in_display_order() {
    let mut t = Town::new();
    let (c, keys) = (t.store.community(), t.store.key_log());
    let (heads, auth) = (t.store.heads(&keys), t.store.heads(&c));
    let ann = &mut t.people[ANN];
    let mut made = |n: u8, ts| ann.sign(c, keys, &package(n), &heads, &auth, T0 + ts);
    let (old, new) = (made(1, 10), made(2, 20));
    for e in [new, old] {
        t.store.insert_signed(e).unwrap();
        t.check();
    }
    let device = t.people[ANN].key().public();
    let bytes: Vec<_> = t.check().kps[&device].iter().map(|r| r.bytes[0]).collect();
    assert_eq!(bytes, [1, 2]);
    t.changed_by(|t| t.says(ANN, &package(3)));
}

/// Random histories: late and early pieces and orders, entries that don't
/// know of each other, people who come, go and never were there, and two
/// stores.
#[test]
fn random_logs_are_kept_right() {
    for seed in seeds(0x4B45_5054, 60) {
        let _g = SeedGuard::new("kept::random_logs_are_kept_right", seed);
        random_log(&mut SimRng::new(seed));
    }
}

fn random_log(rng: &mut SimRng) {
    let mut t = Town::new();
    let (c, keys) = (t.store.community(), t.store.key_log());
    let mut others = vec![t.store.clone()];
    let mut commits: Vec<EntryId> = Vec::new();
    // Entries that were signed and haven't arrived.
    let mut late: Vec<SignedEntry> = Vec::new();
    // Heads from earlier, to cite.
    let mut past = vec![(t.store.heads(&keys), t.store.heads(&c))];
    for _ in 0..80 {
        let n = u8::try_from(rng.below(6)).unwrap();
        let by = rng.index(4);
        let some = |rng: &mut SimRng, of: &[EntryId]| match of.len() {
            0 => Hash([n; 32]),
            len => of[rng.index(len)],
        };
        let body = match rng.below(100) {
            0..=13 => Some(package(n)),
            14..=29 => Some(commit(n)),
            30..=39 => {
                let parts = (0..=rng.index(3)).map(|i| blob(n + i as u8).address());
                let parts = Blob::Parts(parts.collect());
                let welcome = rng
                    .chance(500)
                    .then(|| Blob::Parts(vec![blob(n).address()]));
                Some(with(parts, welcome))
            }
            40..=49 => Some(Body::KeyBlob(blob(n + rng.index(3) as u8))),
            50..=64 => Some(order(some(rng, &commits))),
            65..=68 => Some(grant(&t, n)),
            _ => None,
        };
        if let Some(body) = body {
            let (heads, auth) = match rng.chance(300) {
                true => past[rng.index(past.len())].clone(),
                false => (t.store.heads(&keys), t.store.heads(&c)),
            };
            let ts = T0 + rng.below(5);
            let e = t.people[by].sign(c, keys, &body, &heads, &auth, ts);
            if matches!(body, Body::MlsCommit(_)) {
                commits.push(e.id());
            }
            if rng.chance(250) {
                late.push(e);
            } else {
                let _ = t.store.insert_signed(e);
            }
        } else {
            match rng.below(10) {
                0..=3 => {
                    let target = t.people[1 + rng.index(3)].id();
                    let role = [Role::Member, Role::Mod, Role::Admin][rng.index(3)];
                    let body = match rng.below(4) {
                        0 => Body::Ban(Ban {
                            target,
                            reason: None,
                        }),
                        1 => Body::Unban(Unban { target }),
                        2 => Body::MemberAdd(MemberAdd { identity: target }),
                        _ => Body::RoleSet(RoleSet { target, role }),
                    };
                    let heads = match rng.chance(400) {
                        true => past[rng.index(past.len())].1.clone(),
                        false => t.store.heads(&c),
                    };
                    let by = rng.index(2);
                    let e = t.people[by].sign(c, c, &body, &heads, &[], T0);
                    let _ = t.store.insert_signed(e);
                }
                4..=5 if !commits.is_empty() => {
                    let c = some(rng, &commits);
                    if !t.applied.remove(&c) {
                        t.applied.insert(c);
                    }
                }
                6 => others.push(t.store.clone()),
                7 => {
                    let i = rng.index(others.len());
                    std::mem::swap(&mut t.store, &mut others[i]);
                }
                _ => {
                    while !late.is_empty() && rng.chance(700) {
                        let e = late.remove(rng.index(late.len()));
                        let _ = t.store.insert_signed(e);
                    }
                }
            }
        }
        if rng.chance(300) {
            past.push((t.store.heads(&keys), t.store.heads(&c)));
        }
        // (Sometimes a good many things happen at once.)
        if rng.chance(700) {
            t.check();
        }
    }
    t.check();
}
