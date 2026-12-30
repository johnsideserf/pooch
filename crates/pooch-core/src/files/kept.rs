//! Files kept on this device after sending or opening them (spike 11), so
//! that they needn't be downloaded again: how much they may take, and
//! letting go of them.
//!
//! - Only this member's own folder is touched, never the server's: a host
//!   who uses the app on the same computer has two, and what others can
//!   download stays.
//! - Over the limit, the ones not used for longest go first. "Used" means
//!   sent, downloaded or opened.
//! - Never removed: files still being sent (including messages that say
//!   "not sent"), downloads that are running, files being read right now;
//!   and by the limit, none used in the last minute.
//! - A removed file is downloaded again when someone opens it, as long as
//!   the community still has it.

use std::collections::BTreeSet;

use pooch_wire::file::FileId;

use super::MB;
use super::member::{Which, files_of};
use crate::error::CoreError;
use crate::member::{CoreEvent, MemberCore};
use crate::outbox::OutboxState;
use crate::send::Target;

/// How much is kept if nobody chose: 2 GB per community.
pub const DEFAULT_LIMIT: u64 = 2048 * MB;
/// The smallest limit: room for one file of the usual largest size.
pub const MIN_LIMIT: u64 = 100 * MB;
/// Seconds after its last use during which the limit leaves a file alone:
/// somebody is probably about to look at it.
const JUST_USED: u64 = 60;

impl MemberCore {
    /// Bytes the files kept here take. One that has only partly arrived
    /// counts in full.
    pub fn kept_used(&self) -> u64 {
        self.files.store.used()
    }

    /// The most they may take.
    pub fn kept_limit(&self) -> u64 {
        self.profile.config.keep_files.unwrap_or(DEFAULT_LIMIT)
    }

    /// Changes the limit, and keeps to it at once.
    pub fn set_kept_limit(&mut self, bytes: u64) -> Result<(), CoreError> {
        if bytes < MIN_LIMIT {
            return Err(CoreError::Cannot(
                "Pooch needs at least 100 MB for downloaded files.".into(),
                "Choose a larger size, or clear the downloaded files instead.",
            ));
        }
        self.profile.config.keep_files = Some(bytes);
        self.profile.save_config()?;
        self.trim_files();
        Ok(())
    }

    /// Removes every file kept here that isn't needed right now. Returns
    /// how many bytes that made free.
    pub fn clear_files(&mut self) -> u64 {
        let before = self.kept_used();
        let busy = self.busy_files();
        for i in self.files.store.list() {
            if !busy.contains(&i.id) {
                self.let_go(&i.id);
            }
        }
        before.saturating_sub(self.kept_used())
    }

    /// Keeps to the limit.
    pub(crate) fn trim_files(&mut self) {
        let limit = self.kept_limit();
        if self.kept_used() <= limit {
            return;
        }
        let now = (self.clock)() / 1000;
        let busy = self.busy_files();
        let mut old: Vec<(u64, FileId)> = self
            .files
            .store
            .list()
            .into_iter()
            .filter(|i| !busy.contains(&i.id) && now.saturating_sub(i.touched) >= JUST_USED)
            .map(|i| (i.touched, i.id))
            .collect();
        old.sort();
        for (_, id) in old {
            if self.kept_used() <= limit {
                break;
            }
            self.let_go(&id);
        }
    }

    /// Files that have to stay for now.
    fn busy_files(&self) -> BTreeSet<FileId> {
        let unsent = self
            .outbox
            .items()
            .filter(|i| !matches!(i.state, OutboxState::Sent(_)));
        let mut out: BTreeSet<FileId> = unsent.flat_map(files_of).collect();
        out.extend(self.files.running());
        let store = &self.files.store;
        out.extend(
            store
                .list()
                .iter()
                .map(|i| i.id)
                .filter(|id| store.being_read(id)),
        );
        out
    }

    fn let_go(&mut self, id: &FileId) {
        self.stop_fetch(id);
        self.files.store.remove(id);
        self.emit(CoreEvent::File(*id));
    }

    /// Notes that a file was opened, so that it is kept longer.
    pub fn file_opened(&mut self, message: Target, index: usize, which: Which) {
        let Ok(a) = self.attachment(message, index) else {
            return;
        };
        let id = match which {
            Which::File => Some(a.id),
            Which::Preview => a.thumb.map(|t| t.id),
        };
        let now = (self.clock)() / 1000;
        if let Some(id) = id {
            self.files.store.mark_used(&id, now);
        }
    }

    /// True if a message here still has this file, so that it can be
    /// downloaded (again).
    pub fn file_wanted(&self, id: &FileId) -> bool {
        self.files.in_use(self.store(), id)
    }
}
