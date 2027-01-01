//! The key log as it was read, kept from step to step.
//!
//! Reading it takes long: every entry has to be judged by the membership
//! log and decoded. An honest community of twenty has thousands of entries
//! after a year, and an app takes 20 steps a second. So [`Kept`] reads each
//! entry once, when it comes in, and is always equal to what
//! [`KeyLog::read_for`] says, which reads everything.
//!
//! What that depends on, and what happens when it changes:
//!
//! - **The entries of the key log.** They are only ever added, and those
//!   that are new are read. A new one can change what others are worth: an
//!   order makes a Commit count whose author doesn't, and a piece completes
//!   a Commit that waited for it.
//! - **The membership log.** Any new entry can change whether others are
//!   accepted, and who may order: everything is read again.
//! - **The store.** Another one may have as many entries, and not the same
//!   ones: everything is read again.
//! - **What this device has applied.** That only matters for Commits whose
//!   author doesn't count and that nobody has ordered. They are looked at
//!   each time.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use pooch_crypto::PublicKey;
use pooch_log::CommunityStore;
use pooch_wire::body::{Blob, Body};
use pooch_wire::{EntryId, Hash, IdentityId, Kind, SignedEntry};

use crate::blob::resolve;
use crate::chain::KeyLog;

/// See the module's text.
#[derive(Debug, Default)]
pub struct Kept {
    log: KeyLog,
    /// How far the store had grown ([`CommunityStore::grown`]).
    grown: Option<(u64, usize, usize)>,
    /// The `key_blob` entry with each piece. (Not the piece: the store has
    /// it, and large groups have many.)
    pieces: HashMap<Hash, EntryId>,
    /// Commits that lack a piece, by the first that they lack.
    waiting: HashMap<Hash, Vec<Waiting>>,
    /// What sequencers have ordered.
    ordered: BTreeSet<EntryId>,
    /// Commits whose author doesn't count and that no sequencer has
    /// ordered.
    loose: BTreeSet<EntryId>,
    /// Those of them that this device has applied.
    applied: BTreeSet<EntryId>,
    /// Devices whose key packages may not be in display order.
    mixed: BTreeSet<PublicKey>,
    /// How many entries were read so far (tests).
    entries_read: u64,
    /// How often a Commit was decoded, and a piece fetched (tests).
    work: (u64, u64),
}

/// A Commit that lacks a piece. Anybody can write hundreds that name
/// hundreds each, and the pieces afterwards. So it isn't decoded again for
/// each piece that comes, and no name is looked at twice.
#[derive(Debug)]
struct Waiting {
    commit: EntryId,
    /// The pieces that it names.
    names: Vec<Hash>,
    /// All before this one are there.
    at: usize,
}

impl Kept {
    /// The same as [`KeyLog::read_for`]. `seqs` are the sequencers by the
    /// store's membership log.
    pub fn read<'a>(
        &mut self,
        store: &CommunityStore,
        seqs: &[IdentityId],
        applied: impl Iterator<Item = &'a EntryId>,
    ) -> &KeyLog {
        let grown = store.grown();
        let (which, members, _) = grown;
        if self
            .grown
            .is_none_or(|(w, m, _)| (w, m) != (which, members))
        {
            *self = Kept {
                entries_read: self.entries_read,
                work: self.work,
                ..Kept::default()
            };
        }
        let from = self.grown.map_or(0, |(_, _, n)| n);
        let new = &store.entries_in(&store.key_log())[from..];
        // All pieces first: then a Commit waits only for what isn't there.
        let (pieces, rest): (Vec<_>, Vec<_>) =
            new.iter().partition(|e| e.entry().kind == Kind::KEY_BLOB);
        let came: Vec<Hash> = pieces
            .into_iter()
            .filter_map(|e| self.take_piece(e))
            .collect();
        for piece in came {
            for w in self.waiting.remove(&piece).unwrap_or_default() {
                self.go_on(store, w);
            }
        }
        for e in rest {
            self.take_in(store, seqs, e);
        }
        self.grown = Some(grown);
        self.sort_packages(store);

        let now: BTreeSet<EntryId> = if self.loose.is_empty() {
            BTreeSet::new()
        } else {
            applied
                .filter(|c| self.loose.contains(*c))
                .copied()
                .collect()
        };
        let before = std::mem::replace(&mut self.applied, now.clone());
        for c in before.difference(&now) {
            // (Unless it was ordered meanwhile.)
            if self.loose.contains(c) {
                self.leave_out(c);
            }
        }
        for c in now.difference(&before) {
            self.list(store, c, false);
        }
        &self.log
    }

    /// How many entries were read so far.
    pub(crate) fn entries_read(&self) -> u64 {
        self.entries_read
    }

    /// How often a Commit was decoded, and how often a piece was fetched
    /// (tests).
    #[doc(hidden)]
    pub fn work(&self) -> (u64, u64) {
        self.work
    }

    /// Notes where a piece is. (Whoever it is by: it is found by the hash of
    /// what is in it.)
    fn take_piece(&mut self, e: &SignedEntry) -> Option<Hash> {
        self.entries_read += 1;
        let Ok(Body::KeyBlob(b)) = Body::decode(e.entry().kind, &e.entry().body) else {
            return None;
        };
        let piece = b.address();
        self.pieces.insert(piece, e.id());
        Some(piece)
    }

    /// Goes on with a Commit that waited for a piece, to the next that isn't
    /// there.
    fn go_on(&mut self, store: &CommunityStore, mut w: Waiting) {
        let left = &w.names[w.at..];
        match left.iter().position(|p| !self.pieces.contains_key(p)) {
            Some(n) => {
                w.at += n;
                self.waiting.entry(w.names[w.at]).or_default().push(w);
            }
            None => {
                let c = &w.commit;
                let counts = store.status(c).is_some_and(|s| s.is_accepted());
                if counts || self.ordered.contains(c) || self.applied.contains(c) {
                    self.list(store, c, counts);
                }
            }
        }
    }

    fn take_in(&mut self, store: &CommunityStore, seqs: &[IdentityId], e: &SignedEntry) {
        self.entries_read += 1;
        let (id, f) = (e.id(), e.entry());
        let accepted = store.status(&id).is_some_and(|s| s.is_accepted());
        if f.kind == Kind::MLS_COMMIT {
            if accepted || self.ordered.contains(&id) {
                self.list(store, &id, accepted);
            } else {
                self.loose.insert(id);
            }
            return;
        }
        if !accepted {
            return;
        }
        let Ok(body) = Body::decode(f.kind, &f.body) else {
            return;
        };
        match &body {
            Body::KeyPackage(_) => {
                // One that came after the newest is the newest. Otherwise
                // only the whole log says.
                let last = self.log.kps.get(&f.device).and_then(|v| v.last());
                if last.is_some_and(|l| !store.is_ancestor(&l.entry, &id)) {
                    self.mixed.insert(f.device);
                }
            }
            Body::MlsOrder(b) if seqs.contains(&e.author_identity()) => {
                self.ordered.insert(b.commit);
                if self.loose.remove(&b.commit) {
                    self.list(store, &b.commit, false);
                }
            }
            _ => {}
        }
        self.log.add(e, body);
    }

    /// Lists a Commit, or notes what it waits for.
    fn list(&mut self, store: &CommunityStore, id: &EntryId, counts: bool) {
        let Some(e) = store.get(id) else { return };
        self.work.0 += 1;
        let Ok(Body::MlsCommit(b)) = Body::decode(e.entry().kind, &e.entry().body) else {
            return;
        };
        let names: Vec<Hash> = [Some(&b.commit), b.welcome.as_ref()]
            .into_iter()
            .flatten()
            .filter_map(|blob| match blob {
                Blob::Parts(parts) => Some(parts),
                Blob::Inline(_) => None,
            })
            .flatten()
            .copied()
            .collect();
        if let Some(at) = names.iter().position(|p| !self.pieces.contains_key(p)) {
            let first = names[at];
            let w = Waiting {
                commit: *id,
                names,
                at,
            };
            self.waiting.entry(first).or_default().push(w);
            return;
        }
        let mut pieces = HashMap::new();
        for p in names {
            if let Some(piece) = self.piece(store, &p) {
                pieces.insert(p, piece);
            }
        }
        let Some(commit) = resolve(&b.commit, &pieces) else {
            return;
        };
        let welcome = b.welcome.as_ref().and_then(|w| resolve(w, &pieces));
        self.log.add_commit(e, &b, commit, welcome, counts);
    }

    fn piece(&mut self, store: &CommunityStore, hash: &Hash) -> Option<Vec<u8>> {
        let e = store.get(self.pieces.get(hash)?)?.entry();
        self.work.1 += 1;
        match Body::decode(e.kind, &e.body) {
            Ok(Body::KeyBlob(b)) => Some(b.data),
            _ => None,
        }
    }

    fn leave_out(&mut self, id: &EntryId) {
        let Some(rec) = self.log.commits.remove(id) else {
            return;
        };
        let slot = (rec.group, rec.epoch, rec.prev);
        if let Some(there) = self.log.slots.get_mut(&slot) {
            there.retain(|c| c != id);
            if there.is_empty() {
                self.log.slots.remove(&slot);
            }
        }
    }

    /// Puts key packages in display order where that isn't the order in
    /// which they came. (A new entry has none after it, so it changes
    /// nothing about the order of the others.)
    fn sort_packages(&mut self, store: &CommunityStore) {
        if self.mixed.is_empty() {
            return;
        }
        let order = store.display_order(&store.key_log()).unwrap_or_default();
        let place: HashMap<EntryId, usize> = order.into_iter().zip(0..).collect();
        for device in std::mem::take(&mut self.mixed) {
            if let Some(there) = self.log.kps.get_mut(&device) {
                there.sort_by_key(|r| place.get(&r.entry).copied());
            }
        }
    }
}

/// What a [`Kept`] log differs in from `right`, in a few words.
pub fn difference(kept: &KeyLog, right: &KeyLog) -> Option<String> {
    fn of<K: Ord + std::fmt::Debug, V: PartialEq>(
        what: &str,
        kept: &BTreeMap<K, V>,
        right: &BTreeMap<K, V>,
    ) -> Option<String> {
        let keys: BTreeSet<&K> = kept.keys().chain(right.keys()).collect();
        let mut wrong = keys.into_iter().filter(|k| kept.get(k) != right.get(k));
        let first = wrong.next()?;
        let there = (kept.contains_key(first), right.contains_key(first));
        Some(format!(
            "{what} {first:?} and {} more (kept, right: {there:?})",
            wrong.count()
        ))
    }
    of("key packages of", &kept.kps, &right.kps)
        .or_else(|| of("Commit", &kept.commits, &right.commits))
        .or_else(|| of("slot", &kept.slots, &right.slots))
        .or_else(|| of("orders for", &kept.orders, &right.orders))
        .or_else(|| of("grant", &kept.grants, &right.grants))
}
