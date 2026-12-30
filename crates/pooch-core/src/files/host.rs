//! The server's side of files.
//!
//! **Fetching.** Knowing a file's ID is never enough. Each `Get` is
//! answered only if, now, the asker is a member on a valid device, and an
//! accepted, undeleted message by the file's uploader uses it, in a log
//! they may read, from a time their history setting covers; an agent also
//! needs `can_read_attachments`. Every "no" reads the same, so it doesn't
//! tell an outsider whether the file exists.
//!
//! **Storing.** A file's full size is set aside when its upload begins,
//! against the per-file limit, the total, and what one member may have
//! lying around unused. Uploads no message uses are deleted after a day.

use std::collections::{BTreeMap, VecDeque};

use pooch_auth::{agent_access, effective_agent_caps};
use pooch_crypto::PublicKey;
use pooch_files::store::FileStore;
use pooch_files::{FilesError, size_words};
use pooch_group::HistoryPolicy;
use pooch_group::period::week_of;
use pooch_log::CommunityStore;
use pooch_transport::PeerId;
use pooch_wire::body::Body;
use pooch_wire::envelope::SealHeader;
use pooch_wire::file::{FileId, FileMsg, MAX_FILES, MAX_THUMB, Manifest};
use pooch_wire::{ChannelId, EntryId, IdentityId, SignedEntry};

use super::FileLimits;
use super::index::{Index, Use};

/// File messages handled for one peer in one tick.
const PER_TICK: usize = 64;
/// More than this waiting from one peer, and the rest is dropped (it asks
/// again).
const MAX_WAITING: usize = 256;
/// Seconds an unused upload is kept after its last piece came.
pub(crate) const IDLE_LIFE: u64 = 24 * 60 * 60;
/// Seconds an unused upload is kept at most.
pub(crate) const UNUSED_LIFE: u64 = 7 * 24 * 60 * 60;
/// Unused files one member can have at a time: two full messages' worth,
/// previews included.
const MAX_UNUSED_FILES: usize = 4 * MAX_FILES;
/// Ticks between looking for uploads to clean up (a minute).
const SWEEP_EVERY: u64 = 1200;
/// Ticks between writing down the progress of unfinished uploads (5 s).
const FLUSH_EVERY: u64 = 100;

/// Who is asking, as the session proved it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Asker {
    pub(crate) peer: PeerId,
    pub(crate) identity: IdentityId,
    pub(crate) device: PublicKey,
}

#[derive(Debug, Default)]
struct Queue {
    handled: usize,
    waiting: VecDeque<(Asker, FileMsg)>,
}

/// The server's files.
#[derive(Debug)]
pub(crate) struct HostFiles {
    files: FileStore,
    index: Index,
    limits: FileLimits,
    history: HistoryPolicy,
    queues: BTreeMap<PeerId, Queue>,
    /// Answers to "may this session fetch this file", until anything that
    /// could change them comes in.
    allowed: BTreeMap<(PeerId, FileId), bool>,
    out: VecDeque<(PeerId, FileMsg)>,
    ticks: u64,
}

fn refused(id: FileId, code: &str, message: &str) -> FileMsg {
    FileMsg::Refused {
        id,
        code: code.into(),
        message: message.into(),
    }
}

impl HostFiles {
    pub(crate) fn open(
        dir: &std::path::Path,
        store: &CommunityStore,
        limits: FileLimits,
        history: HistoryPolicy,
    ) -> Result<HostFiles, FilesError> {
        Ok(HostFiles {
            files: FileStore::open(dir)?,
            index: Index::build(store),
            limits,
            history,
            queues: BTreeMap::new(),
            allowed: BTreeMap::new(),
            out: VecDeque::new(),
            ticks: 0,
        })
    }

    pub(crate) fn limits(&self) -> FileLimits {
        self.limits
    }

    pub(crate) fn set_limits(&mut self, limits: FileLimits) {
        self.limits = limits;
    }

    /// Bytes set aside for files.
    pub(crate) fn used(&self) -> u64 {
        self.files.used()
    }

    pub(crate) fn store(&self) -> &FileStore {
        &self.files
    }

    /// The next message to send.
    pub(crate) fn next_out(&mut self) -> Option<(PeerId, FileMsg)> {
        self.out.pop_front()
    }

    pub(crate) fn peer_gone(&mut self, peer: &PeerId) {
        self.queues.remove(peer);
        self.allowed.retain(|(p, _), _| p != peer);
    }

    /// Takes note of newly stored entries: files they stop using are
    /// deleted right away.
    pub(crate) fn entries_stored(&mut self, store: &CommunityStore, new: &[SignedEntry]) {
        self.allowed.clear();
        for e in new {
            for f in self.index.add(e) {
                self.delete_if_deleted(store, &f);
            }
        }
    }

    /// Something other than an entry may have changed who may read what
    /// (a statement settled a pending message).
    pub(crate) fn standing_changed(&mut self) {
        self.allowed.clear();
    }

    /// Deletes a file if its uploader's messages used it and none does any
    /// more.
    fn delete_if_deleted(&mut self, store: &CommunityStore, id: &FileId) {
        let Some(owner) = self.files.info(id).and_then(|i| i.owner) else {
            return;
        };
        let by_owner: Vec<Use> = self
            .index
            .uses(store, id)
            .filter(|(e, _)| e.entry().author == owner)
            .map(|(_, u)| u)
            .collect();
        if by_owner.contains(&Use::Deleted)
            && !by_owner.contains(&Use::Live)
            && !by_owner.contains(&Use::Pending)
        {
            self.files.remove(id);
        }
    }

    /// True if a message by the uploader uses the complete file.
    fn used_by_owner(&self, store: &CommunityStore, id: &FileId, pending: bool) -> bool {
        let Some(info) = self.files.info(id) else {
            return false;
        };
        info.complete
            && self.index.uses(store, id).any(|(e, u)| {
                Some(e.entry().author) == info.owner
                    && (u == Use::Live || (pending && u == Use::Pending))
            })
    }

    /// A message from a signed-in session.
    pub(crate) fn handle(&mut self, store: &CommunityStore, who: Asker, m: FileMsg, now: u64) {
        let q = self.queues.entry(who.peer).or_default();
        if q.handled >= PER_TICK || !q.waiting.is_empty() {
            if q.waiting.len() < MAX_WAITING {
                q.waiting.push_back((who, m));
            }
            return;
        }
        q.handled += 1;
        self.answer(store, who, m, now);
    }

    /// One tick: what had to wait, and housekeeping now and then. `now` is
    /// in seconds.
    pub(crate) fn tick(&mut self, store: &CommunityStore, now: u64) -> Result<(), FilesError> {
        let mut turn = Vec::new();
        for q in self.queues.values_mut() {
            let n = q.waiting.len().min(PER_TICK);
            q.handled = n;
            turn.extend(q.waiting.drain(..n));
        }
        for (who, m) in turn {
            self.answer(store, who, m, now);
        }
        if self.ticks.is_multiple_of(SWEEP_EVERY) {
            self.sweep(store, now);
        }
        self.ticks += 1;
        if self.ticks.is_multiple_of(FLUSH_EVERY) {
            self.files.flush()?;
        }
        Ok(())
    }

    /// Deletes files whose messages are gone, and uploads nobody used in
    /// time.
    pub(crate) fn sweep(&mut self, store: &CommunityStore, now: u64) {
        for i in self.files.list() {
            self.delete_if_deleted(store, &i.id);
            if self.used_by_owner(store, &i.id, true) {
                continue;
            }
            if now.saturating_sub(i.touched) >= IDLE_LIFE
                || now.saturating_sub(i.begun) >= UNUSED_LIFE
            {
                self.files.remove(&i.id);
            }
        }
    }

    fn answer(&mut self, store: &CommunityStore, who: Asker, m: FileMsg, now: u64) {
        let reply = match m {
            FileMsg::Begin { id, manifest } => Some(self.begin(store, &who, id, &manifest, now)),
            FileMsg::Put { id, part, bytes } => {
                // Pieces of nobody's upload, or somebody else's, get no
                // answer.
                if self.files.info(&id).and_then(|i| i.owner) != Some(who.identity)
                    || !current(store, &who)
                {
                    return;
                }
                let was = self.files.complete(&id);
                match self.files.put(&id, part, &bytes, now) {
                    Ok(()) => {
                        if !was && self.files.complete(&id) {
                            self.out.push_back((who.peer, self.state_of(id)));
                        }
                        Some(FileMsg::Got { id, part })
                    }
                    // Not what the manifest promised, or too early: it
                    // isn't kept, and the app sends it again.
                    Err(FilesError::Damaged | FilesError::Incomplete | FilesError::Unknown) => None,
                    Err(_) => Some(cant_store(id)),
                }
            }
            FileMsg::Get { id, part } => {
                let key = (who.peer, id);
                let ok = match self.allowed.get(&key) {
                    Some(ok) => *ok,
                    None => {
                        let ok = self.may_fetch(store, &who, &id);
                        self.allowed.insert(key, ok);
                        ok
                    }
                };
                let bytes = ok.then(|| self.files.get(&id, part).ok()).flatten();
                Some(match bytes {
                    Some(bytes) => FileMsg::Data { id, part, bytes },
                    None => refused(
                        id,
                        "file.unavailable",
                        "This file isn't available to you. It may have been deleted.",
                    ),
                })
            }
            FileMsg::Drop { id } => {
                if self.files.info(&id).and_then(|i| i.owner) == Some(who.identity)
                    && !self.used_by_owner(store, &id, true)
                {
                    self.files.remove(&id);
                }
                None
            }
            // Only the server says these.
            FileMsg::State { .. }
            | FileMsg::Got { .. }
            | FileMsg::Data { .. }
            | FileMsg::Refused { .. }
            | FileMsg::Limits { .. } => None,
        };
        if let Some(r) = reply {
            self.out.push_back((who.peer, r));
        }
    }

    fn state_of(&self, id: FileId) -> FileMsg {
        let (pages, chunks) = self.files.missing(&id).unwrap_or_default();
        FileMsg::State { id, pages, chunks }
    }

    fn begin(
        &mut self,
        store: &CommunityStore,
        who: &Asker,
        id: FileId,
        manifest: &[u8],
        now: u64,
    ) -> FileMsg {
        if !current(store, who) {
            return refused(id, "file.not_allowed", "You're not in this community.");
        }
        let view = store.membership();
        if view
            .identities()
            .agent_of(view.graph(), &who.identity)
            .is_some()
        {
            return refused(id, "file.not_allowed", "Agents can't send files yet.");
        }
        if let Some(i) = self.files.info(&id) {
            if i.owner != Some(who.identity) {
                return refused(id, "file.taken", "Attach the file again to send it.");
            }
            self.files.touch(&id, now);
            return self.state_of(id);
        }
        let Some(m) = Manifest::decode(manifest).ok().filter(|m| m.id() == id) else {
            return refused(
                id,
                "file.malformed",
                "Your app described the file in a way the community couldn't read. Update Pooch and try again.",
            );
        };
        let FileLimits {
            max_file,
            max_total,
        } = self.limits;
        if m.size > max_file {
            return refused(
                id,
                "file.too_big",
                &format!(
                    "That file is too big. This community takes files up to {}.",
                    size_words(max_file)
                ),
            );
        }
        let need = m.stored_bytes();
        // What this member uploaded that no message uses: one member can't
        // fill the disk with files nobody sees.
        let unused: Vec<u64> = self
            .files
            .list()
            .into_iter()
            .filter(|i| i.owner == Some(who.identity) && !self.used_by_owner(store, &i.id, false))
            .map(|i| i.stored)
            .collect();
        let per_message = (max_file + max_file / 256 + MAX_THUMB + 4096) * MAX_FILES as u64;
        let share = per_message.min((max_total / 4).max(need));
        let lying = unused.iter().sum::<u64>();
        if unused.len() >= MAX_UNUSED_FILES || lying.saturating_add(need) > share {
            return refused(
                id,
                "file.wait",
                "Your other files have to finish sending first.",
            );
        }
        if self.files.used().saturating_add(need) > max_total {
            return refused(
                id,
                "file.storage_full",
                &format!(
                    "This community's file storage is full ({}). An admin can delete old files or raise the limit.",
                    size_words(max_total)
                ),
            );
        }
        match self.files.begin(&m, Some(who.identity), now) {
            Ok(_) => self.state_of(id),
            Err(_) => cant_store(id),
        }
    }

    fn may_fetch(&self, store: &CommunityStore, who: &Asker, id: &FileId) -> bool {
        let Some(owner) = self.files.info(id).and_then(|i| i.owner) else {
            return false;
        };
        current(store, who)
            && self.index.uses(store, id).any(|(e, u)| {
                u == Use::Live
                    && e.entry().author == owner
                    && may_read(store, self.history, &who.identity, e)
            })
    }
}

fn cant_store(id: FileId) -> FileMsg {
    refused(
        id,
        "file.server_storage",
        "The community's server couldn't save the file. Ask whoever runs it to check its disk.",
    )
}

/// A member now, on a device that is theirs now.
fn current(store: &CommunityStore, who: &Asker) -> bool {
    let view = store.membership();
    view.state().is_member(&who.identity)
        && view.device_valid_at(&who.identity, &who.device, &view.heads())
}

/// May `who` have the files of message `e`: they may read its log now, and
/// could when it was written, or the history setting covers it.
fn may_read(
    store: &CommunityStore,
    history: HistoryPolicy,
    who: &IdentityId,
    e: &SignedEntry,
) -> bool {
    let f = e.entry();
    if SealHeader::of(f).is_none() {
        return false;
    }
    let Some(channel) = store.channel_of(&f.log) else {
        return false;
    };
    let view = store.membership();
    let state = view.state();
    if !state.may_access(who, &channel) {
        return false;
    }
    let then = view.state_at(&f.auth_heads);
    if let Some(access) = agent_access(view, &state, who, &channel) {
        // An agent: the owner's and the admins' permission, and for what
        // came before it, their permission for that too.
        let files = effective_agent_caps(&state, who).is_some_and(|c| c.can_read_attachments);
        if !access.read || !files {
            return false;
        }
        let could = agent_access(view, &then, who, &channel).is_some_and(|a| a.read);
        if !could && !access.history {
            return false;
        }
    }
    if then.may_access(who, &channel) {
        return true;
    }
    match history {
        HistoryPolicy::Everything => true,
        HistoryPolicy::FromJoin => false,
        HistoryPolicy::LastDays(n) => {
            // The keys they were given open the weeks that overlap the
            // last n days before they were let in (`pooch_group::history`).
            let_in_at(store, who, &channel).is_some_and(|at| {
                let from = at.saturating_sub(u64::from(n) * 86_400_000);
                week_of(f.ts) >= week_of(from)
            })
        }
    }
}

/// When `who` was last let into `channel`, by the clock of the device that
/// did it: added to the community, or a change to who may read the channel
/// that let them in (one that only kept them in doesn't count).
fn let_in_at(store: &CommunityStore, who: &IdentityId, channel: &ChannelId) -> Option<u64> {
    let view = store.membership();
    let may = |heads: &[EntryId]| view.state_at(heads).may_access(who, channel);
    view.entries()
        .iter()
        .filter(|e| {
            view.is_effective(&e.id())
                && match Body::decode(e.entry().kind, &e.entry().body) {
                    Ok(Body::MemberAdd(b)) => b.identity == *who,
                    Ok(Body::ChannelMembers(b)) => {
                        b.channel == *channel && !may(&e.entry().parents) && may(&[e.id()])
                    }
                    _ => false,
                }
        })
        .map(|e| e.entry().ts)
        .max()
}
