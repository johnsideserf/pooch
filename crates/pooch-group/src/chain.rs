//! Reading the key log, and choosing each group's Commit chain.
//!
//! **Ordering in plain words.** Anyone in a group may *propose* a Commit
//! (an `mls_commit` entry naming the epoch it starts from and the Commit
//! before it). A Commit only counts once a **sequencer** has *ordered* it
//! with a signed `mls_order` entry. A sequencer orders at most one Commit
//! per slot (group, epoch, previous Commit). Members walk the chain from
//! the group's first Commit: at each slot they take the ordered Commit
//! whose best order comes from the highest-priority sequencer, ties to the
//! lower Commit entry ID, skipping Commits they found invalid. That gives
//! every member the same chain once they hold the same entries, whatever
//! order the entries arrived in.
//!
//! The pieces here are pure: [`KeyLog::read`] collects accepted key-log
//! entries, [`KeyLog::ranked`] ranks a slot's ordered Commits, and
//! [`chain`] walks the chain given which Commits are invalid. The engine
//! runs the same walk while applying Commits, because only a member at
//! the right epoch can tell whether a Commit is valid.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use pooch_crypto::PublicKey;
use pooch_log::CommunityStore;
use pooch_wire::body::{Body, GroupRef, MlsCommit};
use pooch_wire::{EntryId, Hash, IdentityId, Kind, SignedEntry};

use crate::blob::resolve;
use crate::roster::sequencers;

/// A published key package.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KpRec {
    /// The `key_package` entry.
    pub entry: EntryId,
    /// Its author.
    pub identity: IdentityId,
    /// Its signing device (= the leaf it is for).
    pub device: PublicKey,
    /// The MLS KeyPackage (TLS encoding).
    pub bytes: Vec<u8>,
}

/// A proposed Commit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommitRec {
    /// The `mls_commit` entry.
    pub id: EntryId,
    /// Author identity.
    pub author: IdentityId,
    /// Author device.
    pub device: PublicKey,
    /// The group.
    pub group: GroupRef,
    /// The epoch it starts from.
    pub epoch: u64,
    /// The chain Commit before it (`None` for a group's first).
    pub prev: Option<EntryId>,
    /// The MLS Commit message.
    pub commit: Vec<u8>,
    /// The MLS Welcome for added leaves.
    pub welcome: Option<Vec<u8>>,
    /// Membership heads the author cited: membership checks use the state
    /// there, so a Commit's validity never changes later.
    pub auth_heads: Vec<EntryId>,
    /// Whether the entry counts by what is known today. If not, it may have
    /// been allowed by what its author knew: see [`KeyLog::read_for`].
    pub counts: bool,
}

/// A sequencer's order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OrderRec {
    /// The `mls_order` entry.
    pub id: EntryId,
    /// The sequencer identity.
    pub author: IdentityId,
    /// The group.
    pub group: GroupRef,
    /// The epoch.
    pub epoch: u64,
    /// The Commit ordered.
    pub commit: EntryId,
}

/// A history grant.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GrantRec {
    /// The `history_grant` entry.
    pub id: EntryId,
    /// Who granted.
    pub author: IdentityId,
    /// The group.
    pub group: GroupRef,
    /// The device it is for.
    pub device: PublicKey,
    /// The key package whose init key it is sealed to.
    pub key_package: EntryId,
    /// HPKE KEM output.
    pub kem_output: Vec<u8>,
    /// HPKE ciphertext.
    pub ciphertext: Vec<u8>,
}

/// A slot: group, epoch, previous chain Commit.
pub type Slot = (GroupRef, u64, Option<EntryId>);

/// The accepted entries of a key log.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KeyLog {
    /// Key packages per device, in display order.
    pub kps: BTreeMap<PublicKey, Vec<KpRec>>,
    /// Commits by entry ID.
    pub commits: BTreeMap<EntryId, CommitRec>,
    /// Commit IDs per slot, sorted.
    pub slots: BTreeMap<Slot, Vec<EntryId>>,
    /// Orders by the Commit that they are for, sorted by entry ID.
    pub orders: BTreeMap<EntryId, Vec<OrderRec>>,
    /// Grants by entry ID.
    pub grants: BTreeMap<EntryId, GrantRec>,
}

impl KeyLog {
    /// Collects the store's accepted key-log entries, and ordered Commits
    /// that may have been allowed when they were made
    /// ([`KeyLog::read_for`] a device that has applied none).
    pub fn read(store: &CommunityStore) -> KeyLog {
        let view = store.membership();
        let seqs = sequencers(view, &view.state());
        KeyLog::read_for(store, &seqs, &BTreeSet::new())
    }

    /// [`KeyLog::read`] for a device that has applied the Commits in
    /// `applied`.
    ///
    /// A Commit whose author doesn't count any more, or never did, still
    /// counts if it was allowed by what they knew. Others may have built on
    /// it: without it the chain would end there for everybody, the server
    /// included. (The next Commit takes the author out.) So one that is
    /// ordered is listed, and one that this device has applied: its order
    /// may have fallen with an admin, and then whoever has it orders it
    /// again. No other can be in a chain.
    ///
    /// Whether it was allowed isn't asked here. To find out, an old state of
    /// the community has to be worked out, and thousands of such Commits can
    /// be ordered: an admin orders what they like, and in a direct message
    /// the server can't tell. The engine asks when it comes to the slot, a
    /// few at a time, and remembers the answer.
    ///
    /// `applied` differs between devices, but [`KeyLog::ranked`] doesn't: it
    /// lists only what is ordered.
    pub fn read_for(
        store: &CommunityStore,
        seqs: &[IdentityId],
        applied: &BTreeSet<EntryId>,
    ) -> KeyLog {
        let mut k = KeyLog::default();
        let mut bodies = Vec::new();
        let mut out = Vec::new();
        let mut pieces: HashMap<Hash, Vec<u8>> = HashMap::new();
        for e in store.key_entries() {
            let f = e.entry();
            let accepted = store.status(&e.id()).is_some_and(|s| s.is_accepted());
            if !accepted && f.kind == Kind::MLS_COMMIT {
                out.push(e);
            }
            // Pieces are found by the hash of what is in them, so it doesn't
            // matter whose they are.
            if !accepted && f.kind != Kind::KEY_BLOB {
                continue;
            }
            let Ok(body) = Body::decode(f.kind, &f.body) else {
                continue;
            };
            if let Body::KeyBlob(b) = body {
                pieces.insert(b.address(), b.data);
            } else {
                bodies.push((e, body));
            }
        }
        let ordered: BTreeSet<EntryId> = bodies
            .iter()
            .filter(|(e, _)| seqs.contains(&e.author_identity()))
            .filter_map(|(_, b)| match b {
                Body::MlsOrder(o) => Some(o.commit),
                _ => None,
            })
            .collect();
        let counted = bodies.len();
        for e in out {
            let id = e.id();
            if (ordered.contains(&id) || applied.contains(&id))
                && let Ok(body) = Body::decode(e.entry().kind, &e.entry().body)
            {
                bodies.push((e, body));
            }
        }
        for (i, (e, body)) in bodies.into_iter().enumerate() {
            match body {
                Body::MlsCommit(b) => {
                    // Not a candidate until every piece has arrived.
                    let Some(commit) = resolve(&b.commit, &pieces) else {
                        continue;
                    };
                    let welcome = match &b.welcome {
                        None => None,
                        Some(w) => match resolve(w, &pieces) {
                            Some(w) => Some(w),
                            None => continue,
                        },
                    };
                    k.add_commit(e, &b, commit, welcome, i < counted);
                }
                other => k.add(e, other),
            }
        }
        k
    }

    pub(crate) fn add_commit(
        &mut self,
        e: &SignedEntry,
        b: &MlsCommit,
        commit: Vec<u8>,
        welcome: Option<Vec<u8>>,
        counts: bool,
    ) {
        let (id, f) = (e.id(), e.entry());
        let slot = self.slots.entry((b.group, b.epoch, b.prev)).or_default();
        if let Err(at) = slot.binary_search(&id) {
            slot.insert(at, id);
        }
        let rec = CommitRec {
            id,
            author: e.author_identity(),
            device: f.device,
            group: b.group,
            epoch: b.epoch,
            prev: b.prev,
            commit,
            welcome,
            auth_heads: f.auth_heads.clone(),
            counts,
        };
        self.commits.insert(id, rec);
    }

    /// Adds an accepted entry that isn't a Commit: a key package as the
    /// newest of its device.
    pub(crate) fn add(&mut self, e: &SignedEntry, body: Body) {
        let (id, device) = (e.id(), e.entry().device);
        match body {
            Body::KeyPackage(b) => self.kps.entry(device).or_default().push(KpRec {
                entry: id,
                identity: e.author_identity(),
                device,
                bytes: b.key_package,
            }),
            Body::MlsOrder(b) => {
                let there = self.orders.entry(b.commit).or_default();
                let at = there.partition_point(|o| o.id < id);
                let rec = OrderRec {
                    id,
                    author: e.author_identity(),
                    group: b.group,
                    epoch: b.epoch,
                    commit: b.commit,
                };
                there.insert(at, rec);
            }
            Body::HistoryGrant(b) => {
                let rec = GrantRec {
                    id,
                    author: e.author_identity(),
                    group: b.group,
                    device: b.device,
                    key_package: b.key_package,
                    kem_output: b.kem_output,
                    ciphertext: b.ciphertext,
                };
                self.grants.insert(id, rec);
            }
            _ => {}
        }
    }

    /// Every Commit proposed at a slot, sorted by entry ID.
    pub fn candidates(&self, slot: &Slot) -> &[EntryId] {
        self.slots.get(slot).map(Vec::as_slice).unwrap_or(&[])
    }

    /// The ordered Commits at a slot, best first, with the priority of
    /// their best order (index into `sequencers`). Only orders from
    /// sequencers count. A sequencer that is a group member orders one
    /// Commit per slot; one that can't check Commits (not a member) may
    /// order one per committer, and members then take the lowest valid
    /// one. Either way the ranking is the same everywhere.
    pub fn ranked(&self, slot: &Slot, sequencers: &[IdentityId]) -> Vec<(usize, EntryId)> {
        let mut out: Vec<(usize, EntryId)> = Vec::new();
        for id in self.candidates(slot) {
            let Some(c) = self.commits.get(id) else {
                continue;
            };
            let orders = self.orders_for(id).iter();
            let best = orders
                .filter(|o| o.group == c.group && o.epoch == c.epoch)
                .filter_map(|o| sequencers.iter().position(|s| *s == o.author))
                .min();
            out.extend(best.map(|p| (p, *id)));
        }
        out.sort();
        out
    }

    /// The orders for a Commit.
    pub fn orders_for(&self, commit: &EntryId) -> &[OrderRec] {
        self.orders.get(commit).map_or(&[], Vec::as_slice)
    }

    /// True if any sequencer ordered something at this slot.
    pub fn slot_ordered(&self, slot: &Slot, sequencers: &[IdentityId]) -> bool {
        !self.ranked(slot, sequencers).is_empty()
    }
}

/// Walks a group's chain: at each slot the best-ranked ordered Commit not
/// in `invalid`. Returns the chain's Commit IDs (index = starting epoch).
pub fn chain(
    log: &KeyLog,
    group: &GroupRef,
    sequencers: &[IdentityId],
    invalid: &BTreeSet<EntryId>,
) -> Vec<EntryId> {
    let mut out: Vec<EntryId> = Vec::new();
    loop {
        let slot = (*group, out.len() as u64, out.last().copied());
        let next = log
            .ranked(&slot, sequencers)
            .into_iter()
            .map(|(_, c)| c)
            .find(|c| !invalid.contains(c));
        match next {
            Some(c) if !out.contains(&c) => out.push(c),
            _ => return out,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pooch_wire::Hash;

    fn commit(id: u8, epoch: u64, prev: Option<u8>) -> CommitRec {
        CommitRec {
            id: Hash([id; 32]),
            author: Hash([100; 32]),
            device: PublicKey([1; 32]),
            group: Hash([50; 32]),
            epoch,
            prev: prev.map(|p| Hash([p; 32])),
            commit: vec![id],
            welcome: None,
            auth_heads: Vec::new(),
            counts: true,
        }
    }

    fn order(id: u8, by: u8, c: &CommitRec) -> OrderRec {
        OrderRec {
            id: Hash([id; 32]),
            author: Hash([by; 32]),
            group: c.group,
            epoch: c.epoch,
            commit: c.id,
        }
    }

    fn log(commits: &[CommitRec], orders: &[OrderRec]) -> KeyLog {
        let mut k = KeyLog::default();
        for c in commits {
            k.slots
                .entry((c.group, c.epoch, c.prev))
                .or_default()
                .push(c.id);
            k.commits.insert(c.id, c.clone());
        }
        for ids in k.slots.values_mut() {
            ids.sort();
        }
        for o in orders {
            k.orders.entry(o.commit).or_default().push(o.clone());
        }
        k
    }

    const PRIMARY: u8 = 200;
    const BACKUP: u8 = 201;
    const ADMIN: u8 = 202;

    fn seqs() -> Vec<IdentityId> {
        vec![Hash([PRIMARY; 32]), Hash([BACKUP; 32]), Hash([ADMIN; 32])]
    }

    #[test]
    fn unordered_commits_never_count() {
        let a = commit(1, 0, None);
        let k = log(std::slice::from_ref(&a), &[]);
        assert!(chain(&k, &a.group, &seqs(), &BTreeSet::new()).is_empty());
    }

    #[test]
    fn orders_from_non_sequencers_are_ignored() {
        let a = commit(1, 0, None);
        let k = log(std::slice::from_ref(&a), &[order(10, 99, &a)]);
        assert!(chain(&k, &a.group, &seqs(), &BTreeSet::new()).is_empty());
    }

    #[test]
    fn higher_priority_sequencer_wins_split_brain() {
        let a = commit(1, 0, None);
        let b0 = commit(2, 1, Some(1));
        let b1 = commit(3, 2, Some(2));
        let c0 = commit(4, 1, Some(1));
        let k = log(
            &[a.clone(), b0.clone(), b1.clone(), c0.clone()],
            &[
                order(10, PRIMARY, &a),
                order(11, ADMIN, &b0),
                order(12, ADMIN, &b1),
                order(13, BACKUP, &c0),
            ],
        );
        assert_eq!(
            chain(&k, &a.group, &seqs(), &BTreeSet::new()),
            vec![a.id, c0.id]
        );
    }

    #[test]
    fn ties_go_to_the_lower_commit_and_invalid_ones_are_skipped() {
        let a = commit(1, 0, None);
        let x = commit(7, 1, Some(1));
        let y = commit(5, 1, Some(1));
        let k = log(
            &[a.clone(), x.clone(), y.clone()],
            &[
                order(10, PRIMARY, &a),
                order(11, ADMIN, &x),
                order(12, ADMIN, &y),
            ],
        );
        // Two Commits ordered at one slot with equal priority: the lower.
        assert_eq!(
            chain(&k, &a.group, &seqs(), &BTreeSet::new()),
            vec![a.id, y.id]
        );
        // With y invalid, x takes the slot.
        let mut invalid = BTreeSet::new();
        invalid.insert(y.id);
        assert_eq!(chain(&k, &a.group, &seqs(), &invalid), vec![a.id, x.id]);
    }

    #[test]
    fn stale_epoch_commits_are_not_in_the_chain() {
        let a = commit(1, 0, None);
        let b = commit(2, 1, Some(1));
        // A Commit claiming epoch 0 again after a: a different slot.
        let stale = commit(3, 0, Some(1));
        let k = log(
            &[a.clone(), b.clone(), stale.clone()],
            &[
                order(10, PRIMARY, &a),
                order(11, PRIMARY, &b),
                order(12, PRIMARY, &stale),
            ],
        );
        assert_eq!(
            chain(&k, &a.group, &seqs(), &BTreeSet::new()),
            vec![a.id, b.id]
        );
    }
}
