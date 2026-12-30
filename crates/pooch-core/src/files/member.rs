//! A member's side of files.
//!
//! **Sending.** [`MemberCore::queue_with_files`] takes files already
//! encrypted by [`pooch_files::stage::prepare`] (which can run on another
//! thread), keeps them in the profile, and puts the message in the outbox.
//! The upload runs from there: on every connection the server is asked
//! what it is missing, so a restart or a lost connection costs little. The
//! message itself is sent only when the server has confirmed every piece
//! of every file.
//!
//! **Receiving.** Nothing is downloaded by itself: an app asks with
//! [`MemberCore::fetch`] for what it is about to show, which works only
//! for accepted messages that are still there. Pieces already here are
//! kept, so asking again resumes.
//!
//! **Deleting.** When a deletion arrives, copies of the message's files
//! that nothing else uses are deleted here too.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use pooch_auth::{agent_access, effective_agent_caps};
use pooch_files::FilesError;
use pooch_files::stage::Prepared;
use pooch_files::store::{FileStore, Reader};
use pooch_log::CommunityStore;
use pooch_wire::body::Body;
use pooch_wire::file::{
    Attachment, FileId, FileKey, FileMsg, MAX_FILES, MAX_THUMB, Manifest, Part, Range,
};
use pooch_wire::{LogId, SignedEntry};

use super::flow::Flow;
use super::index::Index;
use super::{FileLimits, frame};
use crate::Out;
use crate::error::CoreError;
use crate::member::{AuthState, CoreEvent, MemberCore};
use crate::outbox::{OutboxItem, OutboxState};
use crate::send::{Draft, Posted, Target};

/// Transfers that share the window in each direction.
const ACTIVE: usize = 4;
/// Ticks to wait for the server to answer a `Begin` (3 s).
const ASK_AGAIN: u64 = 60;
/// Ticks to wait after "your other files first" (5 s).
const WAIT_AGAIN: u64 = 100;
/// Ticks of that without anything moving before giving up (a minute).
const GIVE_UP: u64 = 1200;
/// Bad pieces in a row before a download gives up.
const MAX_BAD: u32 = 20;
/// Ticks between two progress events for one file.
const PROGRESS_EVERY: u64 = 4;
/// Ticks between writing down the progress of unfinished downloads.
const FLUSH_EVERY: u64 = 100;

/// Which of an attachment's two files.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Which {
    /// The file itself.
    File,
    /// Its preview.
    Preview,
}

/// How far a transfer is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Transfer {
    /// Bytes done (of the encrypted file, so roughly).
    pub done: u64,
    /// Bytes in all.
    pub total: u64,
    /// Every piece is where it should be.
    pub complete: bool,
    /// It stopped, and why, in plain words.
    pub failed: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
enum UploadState {
    /// The server has to be asked what it is missing.
    New,
    Asked {
        at: u64,
    },
    Sending,
    /// The server has all of it, on this connection's word.
    Done,
    Wait {
        until: u64,
    },
    Failed(String),
}

#[derive(Debug)]
struct Upload {
    state: UploadState,
    pages: VecDeque<Range>,
    chunks: VecDeque<Range>,
    /// Pieces that counted as lost.
    again: BTreeSet<Part>,
    /// Pieces the server confirmed, and pieces in all.
    done: u64,
    total: u64,
}

impl Upload {
    fn new(store: &FileStore, id: &FileId) -> Upload {
        Upload {
            state: UploadState::New,
            pages: VecDeque::new(),
            chunks: VecDeque::new(),
            again: BTreeSet::new(),
            done: 0,
            total: store.info(id).map_or(1, |i| i.progress.1),
        }
    }

    fn next(&mut self) -> Option<Part> {
        if let Some(p) = self.again.pop_first() {
            return Some(p);
        }
        fn pop(r: &mut VecDeque<Range>) -> Option<u64> {
            let (at, n) = r.pop_front()?;
            if n > 1 {
                r.push_front((at + 1, n - 1));
            }
            Some(at)
        }
        if let Some(p) = pop(&mut self.pages) {
            return Some(Part::Page(p));
        }
        pop(&mut self.chunks).map(Part::Chunk)
    }

    fn pages_left(&self) -> bool {
        !self.pages.is_empty() || self.again.iter().any(|p| matches!(p, Part::Page(_)))
    }
}

#[derive(Debug)]
struct Download {
    /// The size the message states: the manifest must agree.
    size: Option<u64>,
    preview: bool,
    bad: u32,
    failed: Option<String>,
}

/// A member's files and transfers.
#[derive(Debug)]
pub(crate) struct MemberFiles {
    pub(crate) store: FileStore,
    index: Index,
    up: Flow<(FileId, Part)>,
    down: Flow<(FileId, Part)>,
    uploads: BTreeMap<FileId, Upload>,
    downloads: BTreeMap<FileId, Download>,
    told: BTreeMap<FileId, u64>,
    turn: usize,
    /// When an upload last got further.
    moved_at: u64,
}

impl MemberFiles {
    /// Opens the profile's files. Files that no stored entry and no outbox
    /// item uses (a crash between keeping a file and queueing its message)
    /// are deleted.
    pub(crate) fn open(
        dir: &std::path::Path,
        community: &CommunityStore,
        outbox: &crate::outbox::Outbox,
    ) -> Result<MemberFiles, CoreError> {
        let mut m = MemberFiles {
            store: FileStore::open(dir)?,
            index: Index::build(community),
            up: Flow::new(),
            down: Flow::new(),
            uploads: BTreeMap::new(),
            downloads: BTreeMap::new(),
            told: BTreeMap::new(),
            turn: 0,
            moved_at: 0,
        };
        let queued: BTreeSet<FileId> = outbox.items().flat_map(files_of).collect();
        for i in m.store.list() {
            if !queued.contains(&i.id) && !m.index.in_use(community, &i.id) {
                m.store.remove(&i.id);
            }
        }
        Ok(m)
    }

    /// A new connection: ask about every upload again, and forget what was
    /// on its way.
    pub(crate) fn reconnected(&mut self) {
        self.up = Flow::new();
        self.down = Flow::new();
        for u in self.uploads.values_mut() {
            if !matches!(u.state, UploadState::Failed(_)) {
                u.state = UploadState::New;
            }
        }
    }

    /// Downloads that are wanted and haven't failed.
    pub(super) fn running(&self) -> impl Iterator<Item = FileId> {
        let on = self.downloads.iter().filter(|(_, d)| d.failed.is_none());
        on.map(|(id, _)| *id)
    }

    pub(super) fn in_use(&self, store: &CommunityStore, id: &FileId) -> bool {
        self.index.in_use(store, id)
    }

    /// Where each upload is, for a failing test to print.
    #[cfg(test)]
    pub(crate) fn upload_states(&self) -> Vec<String> {
        self.uploads.iter().map(|u| format!("{u:?}")).collect()
    }

    /// True once the server has all of the file.
    fn uploaded(&self, id: &FileId) -> bool {
        self.uploads
            .get(id)
            .is_some_and(|u| u.state == UploadState::Done)
    }

    fn upload_failed(&self, id: &FileId) -> Option<&str> {
        match self.uploads.get(id).map(|u| &u.state) {
            Some(UploadState::Failed(why)) => Some(why),
            _ => None,
        }
    }
}

/// The files of a queued message, previews first.
pub(super) fn files_of(item: &OutboxItem) -> Vec<FileId> {
    let Body::Message(m) = &item.body else {
        return Vec::new();
    };
    let thumbs = m
        .files
        .iter()
        .filter_map(|f| f.thumb.as_ref().map(|t| t.id));
    thumbs.chain(m.files.iter().map(|f| f.id)).collect()
}

fn no_such_file() -> CoreError {
    CoreError::NotFound("That file isn't there any more.".into())
}

impl MemberCore {
    /// Where [`pooch_files::stage::prepare`] should put this member's
    /// files.
    pub fn files_dir(&self) -> &std::path::Path {
        self.files.store.dir()
    }

    /// The largest file this community takes, as the server last said.
    pub fn max_file(&self) -> u64 {
        self.profile
            .config
            .max_file
            .unwrap_or(FileLimits::default().max_file)
    }

    /// Fails unless this member may send files in `log`.
    pub fn check_send_files(&self, log: &LogId) -> Result<(), CoreError> {
        self.check_post(log)?;
        if self.is_agent() {
            return Err(CoreError::NotAllowed("Agents can't send files yet.".into()));
        }
        Ok(())
    }

    fn is_agent(&self) -> bool {
        let view = self.store().membership();
        view.identities()
            .agent_of(view.graph(), &self.identity())
            .is_some()
    }

    /// Queues a message with files (its text may be empty). `draft` must
    /// be a [`Draft::Message`].
    pub fn queue_with_files(
        &mut self,
        log: LogId,
        draft: Draft,
        files: Vec<Prepared>,
    ) -> Result<Posted, CoreError> {
        self.check_send_files(&log)?;
        if files.is_empty() {
            return self.queue(log, draft);
        }
        if files.len() > MAX_FILES {
            return Err(CoreError::Cannot(
                format!("A message can have at most {MAX_FILES} files."),
                "Send the rest in another message.",
            ));
        }
        let now = (self.clock)() / 1000;
        let me = self.identity();
        let mut attachments = Vec::new();
        let mut kept = Vec::new();
        let keep = || -> Result<(), FilesError> {
            for p in files {
                for s in p.files {
                    kept.push(self.files.store.adopt(s, Some(me), now)?);
                }
                attachments.push(p.attachment);
            }
            Ok(())
        };
        let queued = match keep() {
            Ok(()) => self.queue_message(log, draft, attachments),
            Err(e) => Err(e.into()),
        };
        if queued.is_err() {
            for id in kept {
                self.files.store.remove(&id);
            }
        }
        queued
    }

    /// True while a queued message has a file the server doesn't have yet.
    pub(crate) fn uploading(&self, item: &OutboxItem) -> bool {
        item.state == OutboxState::Queued
            && item.attempt_seq.is_none()
            && files_of(item).iter().any(|f| !self.files.uploaded(f))
    }

    /// Why a queued message's files can't be uploaded, if so.
    pub(crate) fn upload_refused(&self, item: &OutboxItem) -> Option<String> {
        files_of(item)
            .iter()
            .find_map(|f| self.files.upload_failed(f))
            .map(str::to_string)
    }

    /// Starts a queued message's uploads afresh (a retry).
    pub(crate) fn restart_uploads(&mut self, item: &OutboxItem) {
        for f in files_of(item) {
            self.files.uploads.remove(&f);
        }
    }

    /// Lets go of a discarded message's files, here and on the server.
    pub(crate) fn drop_files(&mut self, item: &OutboxItem) {
        let queued: BTreeSet<FileId> = self.outbox.items().flat_map(files_of).collect();
        for f in files_of(item) {
            if queued.contains(&f) || self.files.index.in_use(self.node.store(), &f) {
                continue;
            }
            if self.files.uploads.remove(&f).is_some() && *self.auth() == AuthState::Ready {
                self.send_file_msg(&FileMsg::Drop { id: f });
            }
            self.files.up.forget(|(id, _)| *id == f);
            self.files.store.remove(&f);
        }
    }

    /// How far a queued message's files are.
    pub fn upload_progress(&self, item: u64) -> Option<Transfer> {
        let item = self.outbox.get(item)?;
        let files = files_of(item);
        if files.is_empty() {
            return None;
        }
        let mut t = Transfer {
            done: 0,
            total: 0,
            complete: true,
            failed: self.upload_refused(item),
        };
        for f in files {
            let stored = self.files.store.info(&f).map_or(0, |i| i.stored);
            t.total += stored;
            match self.files.uploads.get(&f) {
                Some(u) if u.state == UploadState::Done => t.done += stored,
                Some(u) => {
                    t.complete = false;
                    t.done += part_of(stored, u.done, u.total);
                }
                None => t.complete = false,
            }
        }
        Some(t)
    }

    /// Whether this member may open files in `log`: people who can read
    /// it can; an agent needs its owner's and the admins' permission.
    pub fn may_read_files(&self, log: &LogId) -> bool {
        if !self.is_agent() {
            return true;
        }
        let me = self.identity();
        let state = self.state();
        let Some(channel) = self.store().channel_of(log) else {
            return false;
        };
        agent_access(self.store().membership(), &state, &me, &channel).is_some_and(|a| a.read)
            && effective_agent_caps(&state, &me).is_some_and(|c| c.can_read_attachments)
    }

    /// File number `index` of a message, if this member may open it: the
    /// message must be accepted and still there. A queued message's own
    /// files work too.
    pub fn attachment(&self, message: Target, index: usize) -> Result<Attachment, CoreError> {
        let id = match message {
            Target::Queued(i) => {
                let item = self.outbox.get(i).ok_or_else(no_such_file)?;
                return match &item.body {
                    Body::Message(m) => m.files.get(index).cloned().ok_or_else(no_such_file),
                    _ => Err(no_such_file()),
                };
            }
            Target::Entry(id) => id,
        };
        let log = self
            .store()
            .get(&id)
            .map(|e| e.entry().log)
            .ok_or_else(no_such_file)?;
        if !self.may_read_files(&log) {
            return Err(CoreError::NotAllowed(
                "You don't have permission to read attachments.".into(),
            ));
        }
        let view = self.view(&log).ok_or_else(no_such_file)?;
        let m = view
            .messages
            .iter()
            .find(|m| m.id == id)
            .ok_or_else(no_such_file)?;
        if m.pending {
            return Err(CoreError::NotAllowed(
                "Pooch is still checking this message, so its files aren't opened yet.".into(),
            ));
        }
        m.files.get(index).cloned().ok_or_else(no_such_file)
    }

    /// Starts (or goes on with) downloading a file of a message, and
    /// returns its ID for [`MemberCore::transfer`].
    pub fn fetch(
        &mut self,
        message: Target,
        index: usize,
        which: Which,
    ) -> Result<FileId, CoreError> {
        let a = self.attachment(message, index)?;
        let (id, size) = match which {
            Which::File => (a.id, Some(a.size)),
            Which::Preview => (a.thumb.ok_or_else(no_such_file)?.id, None),
        };
        if self.files.store.complete(&id) {
            return Ok(id);
        }
        let d = self.files.downloads.entry(id).or_insert(Download {
            size,
            preview: which == Which::Preview,
            bad: 0,
            failed: None,
        });
        d.failed = None;
        d.bad = 0;
        Ok(id)
    }

    /// How far a download is; `None` if it was never asked for and isn't
    /// here.
    pub fn transfer(&self, id: &FileId) -> Option<Transfer> {
        let info = self.files.store.info(id);
        let d = self.files.downloads.get(id);
        if info.is_none() && d.is_none() {
            return None;
        }
        let total = info.map_or(0, |i| i.stored);
        Some(Transfer {
            done: info.map_or(0, |i| part_of(total, i.progress.0, i.progress.1)),
            total,
            complete: info.is_some_and(|i| i.complete),
            failed: d.and_then(|d| d.failed.clone()),
        })
    }

    /// True while a download is wanted: asked for, and neither finished nor
    /// stopped.
    pub fn fetching(&self, id: &FileId) -> bool {
        self.files.downloads.contains_key(id)
    }

    /// Stops a download. What has come so far is kept, so asking again
    /// goes on from there.
    pub fn stop_fetch(&mut self, id: &FileId) {
        self.files.downloads.remove(id);
        self.files.down.forget(|(f, _)| f == id);
    }

    /// Opens a downloaded file (or one of your own) for reading.
    pub fn open_file(
        &self,
        message: Target,
        index: usize,
        which: Which,
    ) -> Result<Reader, CoreError> {
        let a = self.attachment(message, index)?;
        let (id, key): (FileId, FileKey) = match which {
            Which::File => (a.id, a.key),
            Which::Preview => {
                let t = a.thumb.ok_or_else(no_such_file)?;
                (t.id, t.key)
            }
        };
        Ok(self.files.store.reader(&id, &key)?)
    }

    fn send_file_msg(&mut self, m: &FileMsg) {
        let to = self.server_peer();
        self.queue_out(Out::Send {
            to,
            bytes: frame(m),
        });
    }

    /// Notes newly stored entries: files of deleted messages go.
    pub(crate) fn files_entries_stored(&mut self, new: &[SignedEntry]) {
        let mut touched = BTreeSet::new();
        for e in new {
            touched.extend(self.files.index.add(e));
        }
        if touched.is_empty() {
            return;
        }
        let queued: BTreeSet<FileId> = self.outbox.items().flat_map(files_of).collect();
        for f in touched {
            if !queued.contains(&f)
                && !self.files.index.in_use(self.node.store(), &f)
                && (self.files.store.info(&f).is_some() || self.files.downloads.contains_key(&f))
            {
                self.stop_fetch(&f);
                self.files.store.remove(&f);
                self.emit(CoreEvent::File(f));
            }
        }
    }

    /// A file channel message from the server.
    pub(crate) fn on_file_msg(&mut self, m: FileMsg, tick: u64) -> Result<(), CoreError> {
        match m {
            FileMsg::Limits { max_file } => {
                self.limits_came();
                if self.profile.config.max_file != Some(max_file) {
                    self.profile.config.max_file = Some(max_file);
                    self.profile.save_config()?;
                }
            }
            FileMsg::State { id, pages, chunks } => {
                let whole = self.files.store.info(&id).map_or(1, |i| i.progress.1);
                let busy = self.files.up.any(|(f, _)| *f == id);
                let Some(u) = self.files.uploads.get_mut(&id) else {
                    return Ok(());
                };
                if pages.is_empty() && chunks.is_empty() {
                    u.state = UploadState::Done;
                    self.files.up.forget(|(f, _)| *f == id);
                    self.emit(CoreEvent::File(id));
                } else if matches!(u.state, UploadState::Asked { .. }) && !busy {
                    let left: u64 = pages.iter().chain(&chunks).map(|r| r.1).sum();
                    u.total = whole;
                    u.done = whole.saturating_sub(left);
                    u.pages = pages.into();
                    u.chunks = chunks.into();
                    u.again.clear();
                    u.state = UploadState::Sending;
                }
            }
            FileMsg::Got { id, part } => {
                self.files.up.answered(&(id, part), tick);
                self.files.moved_at = tick;
                if let Some(u) = self.files.uploads.get_mut(&id) {
                    u.again.remove(&part);
                    u.done = (u.done + 1).min(u.total);
                    self.progress(id, tick);
                }
            }
            FileMsg::Refused { id, code, message } => self.on_refused(id, &code, message, tick),
            FileMsg::Data { id, part, bytes } => self.on_data(id, part, &bytes, tick),
            // Only members say these.
            FileMsg::Begin { .. }
            | FileMsg::Put { .. }
            | FileMsg::Get { .. }
            | FileMsg::Drop { .. } => {}
        }
        Ok(())
    }

    fn on_refused(&mut self, id: FileId, code: &str, message: String, tick: u64) {
        let stuck = tick.saturating_sub(self.files.moved_at) >= GIVE_UP;
        if let Some(u) = self.files.uploads.get_mut(&id)
            && u.state != UploadState::Done
        {
            u.state = if code == "file.wait" && stuck {
                // Nothing of ours is moving, so waiting won't help: the
                // files of one message are too much together.
                UploadState::Failed(
                    "The community can't take all these files at once. Send them in separate messages."
                        .into(),
                )
            } else if code == "file.wait" {
                UploadState::Wait {
                    until: tick + WAIT_AGAIN,
                }
            } else {
                UploadState::Failed(message)
            };
            self.files.up.forget(|(f, _)| *f == id);
        } else if let Some(d) = self.files.downloads.get_mut(&id) {
            d.failed = Some(message);
            self.files.down.forget(|(f, _)| *f == id);
        } else {
            return;
        }
        self.emit(CoreEvent::File(id));
    }

    fn on_data(&mut self, id: FileId, part: Part, bytes: &[u8], tick: u64) {
        self.files.down.answered(&(id, part), tick);
        let now = (self.clock)() / 1000;
        let Some(d) = self.files.downloads.get_mut(&id) else {
            return;
        };
        let stored = match part {
            Part::Manifest => match Manifest::decode(bytes) {
                Ok(m)
                    if m.id() == id
                        && d.size.is_none_or(|s| s == m.size)
                        && (!d.preview || m.size <= MAX_THUMB) =>
                {
                    self.files.store.begin(&m, None, now).map(|_| ())
                }
                _ => Err(FilesError::Damaged),
            },
            _ => self.files.store.put(&id, part, bytes, now),
        };
        match stored {
            Ok(()) => d.bad = 0,
            // Not what the message promised: thrown away, asked for again,
            // but not for ever.
            Err(FilesError::Damaged | FilesError::Incomplete | FilesError::Unknown) => {
                d.bad += 1;
                if d.bad >= MAX_BAD {
                    d.failed = Some(FilesError::Damaged.to_string());
                }
            }
            Err(e) => d.failed = Some(e.to_string()),
        }
        if d.failed.is_some() {
            self.files.down.forget(|(f, _)| *f == id);
            self.emit(CoreEvent::File(id));
        } else if self.files.store.complete(&id) {
            self.files.downloads.remove(&id);
            self.files.told.remove(&id);
            self.emit(CoreEvent::File(id));
        } else {
            self.progress(id, tick);
        }
    }

    fn progress(&mut self, id: FileId, tick: u64) {
        let due = self
            .files
            .told
            .get(&id)
            .is_none_or(|t| tick >= t + PROGRESS_EVERY);
        if due {
            self.files.told.insert(id, tick);
            self.emit(CoreEvent::File(id));
        }
    }

    /// One tick of transfers.
    pub(crate) fn run_files(&mut self, tick: u64) -> Result<(), CoreError> {
        if tick.is_multiple_of(FLUSH_EVERY) {
            self.files.store.flush()?;
            self.trim_files();
        }
        if *self.auth() != AuthState::Ready {
            return Ok(());
        }
        self.files.turn = self.files.turn.wrapping_add(1);
        for m in self.next_uploads(tick) {
            self.send_file_msg(&m);
        }
        for m in self.next_downloads(tick) {
            self.send_file_msg(&m);
        }
        Ok(())
    }

    fn next_uploads(&mut self, tick: u64) -> Vec<FileMsg> {
        let mut wanted: Vec<FileId> = Vec::new();
        for item in self.outbox.items() {
            if item.state == OutboxState::Queued && item.attempt_seq.is_none() {
                wanted.extend(files_of(item));
            }
        }
        let f = &mut self.files;
        // Files whose message was sent, discarded or given up.
        f.uploads.retain(|id, _| wanted.contains(id));
        for (id, part) in f.up.lost(tick) {
            if let Some(u) = f.uploads.get_mut(&id) {
                u.again.insert(part);
            }
        }
        for id in &wanted {
            if !f.uploads.contains_key(id) {
                let u = Upload::new(&f.store, id);
                f.uploads.insert(*id, u);
                f.moved_at = tick;
            }
        }
        let mut out = Vec::new();
        let mut active: Vec<FileId> = Vec::new();
        for id in wanted {
            let Some(u) = f.uploads.get_mut(&id) else {
                continue;
            };
            if active.len() == ACTIVE {
                break;
            }
            match u.state {
                UploadState::Done | UploadState::Failed(_) => continue,
                UploadState::Wait { until } if tick < until => continue,
                UploadState::Asked { at } if tick < at + ASK_AGAIN => {}
                UploadState::Sending => {
                    let idle = u.again.is_empty()
                        && u.pages.is_empty()
                        && u.chunks.is_empty()
                        && !f.up.any(|(x, _)| *x == id);
                    if idle {
                        // Everything was confirmed: is anything missing?
                        u.state = UploadState::New;
                    }
                }
                _ => u.state = UploadState::New,
            }
            if u.state == UploadState::New {
                match f.store.manifest(&id) {
                    Some(m) => {
                        out.push(FileMsg::Begin {
                            id,
                            manifest: m.encode(),
                        });
                        u.state = UploadState::Asked { at: tick };
                    }
                    None => u.state = lost_copy(),
                }
            }
            active.push(id);
        }
        // Pieces, taking turns between the active files.
        let mut idle = 0;
        let mut at = f.turn;
        while f.up.room() > 0 && !active.is_empty() && idle < active.len() {
            let id = active[at % active.len()];
            at += 1;
            idle += 1;
            let Some(u) = f.uploads.get_mut(&id) else {
                continue;
            };
            if u.state != UploadState::Sending {
                continue;
            }
            // A chunk can only be checked once its page is there.
            let pages_first =
                !u.pages_left() && f.up.any(|(x, p)| *x == id && matches!(p, Part::Page(_)));
            if pages_first {
                continue;
            }
            let Some(part) = u.next() else { continue };
            match f.store.get(&id, part) {
                Ok(bytes) => {
                    f.up.sent((id, part), tick);
                    out.push(FileMsg::Put { id, part, bytes });
                    idle = 0;
                }
                Err(_) => u.state = lost_copy(),
            }
        }
        out
    }

    fn next_downloads(&mut self, tick: u64) -> Vec<FileMsg> {
        let f = &mut self.files;
        f.down.lost(tick);
        let mut active: Vec<(FileId, bool)> = f
            .downloads
            .iter()
            .filter(|(_, d)| d.failed.is_none())
            .map(|(id, d)| (*id, d.preview))
            .collect();
        // Previews first: they are small, and someone is looking.
        active.sort_by_key(|(_, preview)| !preview);
        active.truncate(ACTIVE);
        if active.is_empty() || f.down.room() == 0 {
            return Vec::new();
        }
        let mut todo: Vec<(FileId, VecDeque<Part>)> = Vec::new();
        for (id, _) in active {
            let mut parts = VecDeque::new();
            match f.store.missing(&id) {
                Err(_) => parts.push_back(Part::Manifest),
                Ok((pages, chunks)) => {
                    let of_pages = !pages.is_empty();
                    let ranges = if of_pages { pages } else { chunks };
                    let all = ranges.into_iter().flat_map(|(s, n)| s..s + n);
                    for i in all {
                        let p = if of_pages {
                            Part::Page(i)
                        } else {
                            Part::Chunk(i)
                        };
                        if !f.down.has(&(id, p)) {
                            parts.push_back(p);
                        }
                        if parts.len() == f.down.room() {
                            break;
                        }
                    }
                }
            }
            parts.retain(|p| !f.down.has(&(id, *p)));
            todo.push((id, parts));
        }
        let mut out = Vec::new();
        let mut at = f.turn;
        while f.down.room() > 0 && todo.iter().any(|(_, p)| !p.is_empty()) {
            let n = at % todo.len();
            at += 1;
            let (id, parts) = &mut todo[n];
            if let Some(part) = parts.pop_front() {
                f.down.sent((*id, part), tick);
                out.push(FileMsg::Get { id: *id, part });
            }
        }
        out
    }

    /// True while a file is on its way to or from the server.
    pub fn transferring(&self) -> bool {
        self.outbox.items().any(|i| self.uploading(i))
            || self.files.downloads.values().any(|d| d.failed.is_none())
    }

    /// What this device holds of a file (tests).
    #[doc(hidden)]
    pub fn file_store(&self) -> &FileStore {
        &self.files.store
    }

    /// Takes in an entry that came some other way than from the server,
    /// so without the server's word on when it came (test networks:
    /// [`crate::memnet::MemCommunity::hand_over`]).
    pub(crate) fn receive_unanchored(&mut self, entry: &[u8]) {
        let _ = self.node.take_in(entry);
    }

    /// Asks the server for a file without any of this side's checks, as a
    /// modified app that knows the ID could (tests).
    #[cfg(test)]
    pub(crate) fn fetch_unchecked(&mut self, id: FileId) {
        self.files.downloads.insert(
            id,
            Download {
                size: None,
                preview: false,
                bad: 0,
                failed: None,
            },
        );
    }

    /// A message with any attachments at all, as a modified app could post
    /// (tests).
    #[cfg(test)]
    pub(crate) fn post_attachments_unchecked(
        &mut self,
        log: LogId,
        files: Vec<Attachment>,
    ) -> Result<pooch_wire::EntryId, CoreError> {
        self.sign_and_add(
            Some(log),
            &Body::Message(pooch_wire::body::Message {
                files,
                ..Default::default()
            }),
        )
    }
}

/// The share of `total` that `n` of `of` pieces make up.
fn part_of(total: u64, n: u64, of: u64) -> u64 {
    let share = u128::from(total) * u128::from(n) / u128::from(of.max(1));
    u64::try_from(share).unwrap_or(total)
}

fn lost_copy() -> UploadState {
    UploadState::Failed("Pooch's saved copy of the file is damaged. Attach it again.".into())
}
