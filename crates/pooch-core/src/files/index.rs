//! Which entries use which file.
//!
//! Built from what entries say in the clear
//! ([`pooch_wire::file::FileRefs`]), so it is the same on the server, which
//! can't read a DM, and on members. Whether an entry counts is asked fresh
//! each time: a removal or a server statement can change it.

use std::collections::{BTreeMap, BTreeSet};

use pooch_log::{CommunityStore, EntryStatus};
use pooch_wire::envelope::file_refs;
use pooch_wire::file::{FileId, FileRefs};
use pooch_wire::{EntryId, SignedEntry};

/// Where one use of a file stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Use {
    /// In an accepted message that is still there.
    Live,
    /// In a message whose fate isn't decided yet (spike 8).
    Pending,
    /// The message was deleted.
    Deleted,
    /// The message was refused.
    Refused,
}

/// Uses and deletions, by file and by message.
#[derive(Debug, Default)]
pub(crate) struct Index {
    uses: BTreeMap<FileId, BTreeSet<EntryId>>,
    /// Message (first entry) → deletions naming it.
    deletes: BTreeMap<EntryId, BTreeSet<EntryId>>,
    /// Message (first entry) → its files.
    files_of: BTreeMap<EntryId, BTreeSet<FileId>>,
}

impl Index {
    /// Reads every content entry in the store.
    pub(crate) fn build(store: &CommunityStore) -> Index {
        let mut ix = Index::default();
        for l in store.content_logs() {
            let log = l.id(store.community());
            for id in store.display_order(&log).unwrap_or_default() {
                if let Some(e) = store.get(&id) {
                    ix.add(e);
                }
            }
        }
        ix
    }

    /// Adds a newly stored entry. Returns the files whose standing it
    /// changes.
    pub(crate) fn add(&mut self, e: &SignedEntry) -> Vec<FileId> {
        let id = e.id();
        match file_refs(e.entry()) {
            Some(FileRefs::Uses { files, first }) => {
                let of = self.files_of.entry(first.unwrap_or(id)).or_default();
                let mut out = Vec::new();
                for f in files.iter().flat_map(|f| [Some(f.file), f.thumb]).flatten() {
                    of.insert(f);
                    self.uses.entry(f).or_default().insert(id);
                    out.push(f);
                }
                out
            }
            Some(FileRefs::Deletes(m)) => {
                self.deletes.entry(m).or_default().insert(id);
                self.files_of
                    .get(&m)
                    .map(|s| s.iter().copied().collect())
                    .unwrap_or_default()
            }
            None => Vec::new(),
        }
    }

    /// The entries that use `file`, and where each stands.
    pub(crate) fn uses<'a>(
        &'a self,
        store: &'a CommunityStore,
        file: &FileId,
    ) -> impl Iterator<Item = (&'a SignedEntry, Use)> {
        self.uses
            .get(file)
            .into_iter()
            .flatten()
            .filter_map(|id| store.get(id))
            .map(|e| (e, self.standing(store, e)))
    }

    /// True if a message that may still be shown uses the file.
    pub(crate) fn in_use(&self, store: &CommunityStore, file: &FileId) -> bool {
        self.uses(store, file)
            .any(|(_, u)| matches!(u, Use::Live | Use::Pending))
    }

    fn standing(&self, store: &CommunityStore, e: &SignedEntry) -> Use {
        let id = e.id();
        match store.status(&id) {
            Some(EntryStatus::Pending) => return Use::Pending,
            Some(s) if s.is_accepted() => {}
            _ => return Use::Refused,
        }
        let first = match file_refs(e.entry()) {
            Some(FileRefs::Uses { first, .. }) => first.unwrap_or(id),
            _ => id,
        };
        let deleted = self
            .deletes
            .get(&first)
            .into_iter()
            .flatten()
            .filter_map(|d| store.get(d))
            .any(|d| deletes(store, d, e));
        if deleted { Use::Deleted } else { Use::Live }
    }
}

/// The same rule readers follow ([`CommunityStore::may_delete`]): the
/// message's author, or in a channel (never in a DM) a moderator or above.
fn deletes(store: &CommunityStore, d: &SignedEntry, e: &SignedEntry) -> bool {
    let f = d.entry();
    f.log == e.entry().log
        && store.status(&d.id()).is_some_and(|s| s.is_accepted())
        && store.may_delete(&f.log, &f.author, &f.auth_heads, &e.entry().author)
}
