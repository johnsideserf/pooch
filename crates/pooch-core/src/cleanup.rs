//! Ban with clean-up (spike 10): deleting a banned person's messages.
//!
//! **In plain words.** When you ban someone you can also have their recent
//! messages, or all of them, deleted. Your device does it: it signs one
//! ordinary deletion per message, so everyone's app shows "removed by a
//! moderator" and the server deletes the files too. It works in the
//! background, a few at a time, newest first, after anything you or others
//! are saying. If Pooch closes, it carries on when it opens again.
//!
//! **What is saved.** Only what was asked for: who, and from when on
//! (`cleanup.json`). What is left to do is read from the messages
//! themselves, so nothing is done twice or forgotten after a crash.
//!
//! **What it reaches.** Messages in channels and tasks where this person
//! can post. Never DMs, and not restricted channels they aren't in. "The
//! last hour" goes by the time each message claims: someone who set their
//! clock back escapes it, but not "all of them".
//!
//! **When it stops.** It works only while the person is banned and this
//! device may delete others' messages. If the ban is undone, or waits for
//! the owner, the rest stays.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};

use pooch_group::Blocked;
use pooch_log::EntryStatus;
use pooch_store::files::{Privacy, read_optional, write_atomic};
use pooch_wire::body::{Body, Delete, Role};
use pooch_wire::{EntryId, IdentityId, Kind, LogId};
use serde::{Deserialize, Serialize};

use crate::entries::next_seq;
use crate::error::CoreError;
use crate::member::{CoreEvent, MemberCore};
use crate::outbox::OutboxState;

/// File name of the saved clean-ups in a member profile.
pub const FILE: &str = "cleanup.json";
/// Deletions signed per tick (50 ms).
const PER_TICK: usize = 8;
/// Deletions the server hasn't confirmed yet, at most.
const UNCONFIRMED: usize = 64;

/// How far back a clean-up goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Window {
    /// The last hour.
    Hour,
    /// The last 24 hours.
    Day,
    /// The last 7 days.
    Week,
    /// Everything they wrote.
    All,
}

impl Window {
    /// The earliest message time it covers, asked for at `now` (ms).
    pub fn since(self, now: u64) -> u64 {
        const HOUR: u64 = 60 * 60 * 1000;
        match self {
            Window::Hour => now.saturating_sub(HOUR),
            Window::Day => now.saturating_sub(24 * HOUR),
            Window::Week => now.saturating_sub(7 * 24 * HOUR),
            Window::All => 0,
        }
    }
}

/// How a clean-up stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Progress {
    /// Whose messages.
    pub target: IdentityId,
    /// Deleted since Pooch opened.
    pub done: usize,
    /// Still to delete, as far as known.
    pub left: usize,
    /// Working, finished or stopped.
    pub state: ProgressState,
}

/// See [`Progress`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProgressState {
    /// More to do (now, or when connected).
    Working,
    /// All of it is deleted and the server has it.
    Finished,
    /// Given up: the person isn't banned (any more), or this device may no
    /// longer delete others' messages.
    Stopped,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Saved {
    target: String,
    since: u64,
}

#[derive(Debug)]
struct Job {
    target: IdentityId,
    since: u64,
    done: usize,
    /// Found and not yet deleted, newest first.
    queue: VecDeque<(LogId, EntryId)>,
    /// Signed, not confirmed by the server.
    sent: VecDeque<EntryId>,
}

impl Job {
    fn new(target: IdentityId, since: u64) -> Job {
        Job {
            target,
            since,
            done: 0,
            queue: VecDeque::new(),
            sent: VecDeque::new(),
        }
    }

    fn progress(&self, state: ProgressState) -> Progress {
        Progress {
            target: self.target,
            done: self.done,
            left: self.queue.len(),
            state,
        }
    }
}

/// The clean-ups under way in one profile.
#[derive(Debug)]
pub struct CleanUps {
    path: PathBuf,
    jobs: VecDeque<Job>,
}

impl CleanUps {
    /// Reads what was still to do in the profile in `dir`.
    pub fn open(dir: &Path) -> Result<CleanUps, CoreError> {
        let path = dir.join(FILE);
        let saved: Vec<Saved> = match read_optional(&path)? {
            None => Vec::new(),
            Some(b) => {
                serde_json::from_slice(&b).map_err(|e| CoreError::corrupt(&path, &e.to_string()))?
            }
        };
        let jobs = saved
            .into_iter()
            .filter_map(|s| Some(Job::new(crate::profile::parse_hash(&s.target)?, s.since)))
            .collect();
        Ok(CleanUps { path, jobs })
    }

    fn save(&self) -> Result<(), CoreError> {
        let saved: Vec<Saved> = self
            .jobs
            .iter()
            .map(|j| Saved {
                target: j.target.to_hex(),
                since: j.since,
            })
            .collect();
        let json = serde_json::to_vec_pretty(&saved)
            .map_err(|e| CoreError::corrupt(&self.path, &e.to_string()))?;
        write_atomic(&self.path, &json, Privacy::OwnerOnly)?;
        Ok(())
    }

    /// Saves a new one. With one for the same person already there, the
    /// longer reach counts.
    pub(crate) fn add(&mut self, target: IdentityId, since: u64) -> Result<(), CoreError> {
        match self.jobs.iter_mut().find(|j| j.target == target) {
            Some(j) => {
                j.since = j.since.min(since);
                j.queue.clear();
            }
            None => self.jobs.push_back(Job::new(target, since)),
        }
        self.save()
    }

    /// Forgets the one for `target`; true if there was one.
    pub(crate) fn drop_for(&mut self, target: &IdentityId) -> Result<bool, CoreError> {
        let before = self.jobs.len();
        self.jobs.retain(|j| j.target != *target);
        let had = self.jobs.len() < before;
        if had {
            self.save()?;
        }
        Ok(had)
    }
}

/// What a look through the messages found.
struct Found {
    queue: VecDeque<(LogId, EntryId)>,
    /// Something can't be decided or deleted yet: look again later.
    wait: bool,
}

impl MemberCore {
    /// The clean-ups under way.
    pub fn clean_ups(&self) -> Vec<Progress> {
        self.cleanup
            .jobs
            .iter()
            .map(|j| j.progress(ProgressState::Working))
            .collect()
    }

    /// Stops deleting `target`'s messages. What is deleted stays deleted.
    pub fn stop_clean_up(&mut self, target: IdentityId) -> Result<(), CoreError> {
        if let Some(i) = self.cleanup.jobs.iter().position(|j| j.target == target) {
            self.end_clean_up(i, ProgressState::Stopped)?;
        }
        Ok(())
    }

    fn end_clean_up(&mut self, i: usize, state: ProgressState) -> Result<(), CoreError> {
        if let Some(job) = self.cleanup.jobs.remove(i) {
            self.cleanup.save()?;
            self.emit(CoreEvent::CleanUp(job.progress(state)));
        }
        Ok(())
    }

    /// One tick's worth of deleting: only while caught up with the server
    /// and nothing we wrote is waiting to be sent, and never more ahead of
    /// the server than [`UNCONFIRMED`].
    pub(crate) fn run_clean_up(&mut self) -> Result<(), CoreError> {
        if self.cleanup.jobs.is_empty() || !self.caught_up() {
            return Ok(());
        }
        let busy = self
            .outbox
            .items()
            .any(|i| i.state == OutboxState::Queued && !self.uploading(i));
        if busy {
            return Ok(());
        }
        let state = self.state();
        let me = self.identity();
        let may = state.role(&me) >= Some(Role::Mod);
        let Some(target) = self.cleanup.jobs.front().map(|j| j.target) else {
            return Ok(());
        };
        if !may || !state.is_banned(&target) {
            return self.end_clean_up(0, ProgressState::Stopped);
        }
        while let Some(id) = self.cleanup.jobs[0].sent.front().copied()
            && self.acked(&id)
        {
            self.cleanup.jobs[0].sent.pop_front();
        }
        let unconfirmed = self.cleanup.jobs[0].sent.len();
        if self.cleanup.jobs[0].queue.is_empty() {
            if unconfirmed > 0 {
                return Ok(());
            }
            let since = self.cleanup.jobs[0].since;
            let found = self.find_messages(&target, since);
            if found.queue.is_empty() {
                // The server has the ban, so nothing more of theirs can
                // come in as said before it.
                if !found.wait && self.server_has_ours() {
                    return self.end_clean_up(0, ProgressState::Finished);
                }
                return Ok(());
            }
            self.cleanup.jobs[0].queue = found.queue;
        }
        let n = PER_TICK
            .min(UNCONFIRMED.saturating_sub(unconfirmed))
            .min(self.cleanup.jobs[0].queue.len());
        if n == 0 {
            return Ok(());
        }
        // Reserve all the numbers at once: one write to disk, not eight.
        let mut seq = next_seq(
            self.node.store(),
            &self.profile.device.public(),
            self.profile.config.next_seq,
        );
        self.profile.config.next_seq = seq + n as u64;
        self.profile.save_config()?;
        let now = (self.clock)();
        for _ in 0..n {
            let Some((log, m)) = self.cleanup.jobs[0].queue.pop_front() else {
                break;
            };
            let body = Body::Delete(Delete { target: m });
            match self
                .groups
                .post_with_seq(&mut self.node, &self.profile, log, &body, now, seq)
            {
                Ok(id) => {
                    seq += 1;
                    let job = &mut self.cleanup.jobs[0];
                    job.done += 1;
                    job.sent.push_back(id);
                }
                // Keys catching up: later. Refused: the next look skips it.
                Err(CoreError::NotReady(_)) => {
                    self.cleanup.jobs[0].queue.push_front((log, m));
                    break;
                }
                Err(CoreError::NotAllowed(_) | CoreError::Rejected(_)) => seq += 1,
                Err(e) => return Err(e),
            }
        }
        let p = self.cleanup.jobs[0].progress(ProgressState::Working);
        self.emit(CoreEvent::CleanUp(p));
        Ok(())
    }

    /// `target`'s messages from `since` on that are still there, in the
    /// channels and tasks where we may delete them, newest first.
    fn find_messages(&self, target: &IdentityId, since: u64) -> Found {
        let store = self.node.store();
        let mut found: Vec<(u64, LogId, EntryId)> = Vec::new();
        let mut wait = false;
        for l in store.content_logs() {
            let log = l.id(store.community());
            // Never DMs (nobody may), nor where we can't post.
            if !store.is_channel(&log) || self.check_post(&log).is_err() {
                continue;
            }
            let theirs: Vec<EntryId> = store
                .display_order(&log)
                .unwrap_or_default()
                .into_iter()
                .filter(|id| {
                    store.get(id).is_some_and(|e| {
                        let f = e.entry();
                        f.kind == Kind::MESSAGE && f.author == *target && f.ts >= since
                    })
                })
                .collect();
            if theirs.is_empty() {
                continue;
            }
            match self.groups.can_post(store, &log) {
                Ok(()) => {}
                Err(Blocked::NotAllowed | Blocked::UnknownLog) => continue,
                Err(_) => {
                    wait = true;
                    continue;
                }
            }
            let Some(view) = self.groups.view(store, &log) else {
                continue;
            };
            let shown: BTreeMap<EntryId, bool> =
                view.messages.iter().map(|m| (m.id, m.deleted)).collect();
            let mut unreadable: Vec<(u64, EntryId)> = Vec::new();
            for id in theirs {
                let Some(e) = store.get(&id) else { continue };
                match (store.status(&id), shown.get(&id)) {
                    (Some(EntryStatus::Pending), _) => wait = true,
                    (Some(s), Some(false)) if s.is_accepted() => {
                        found.push((e.entry().ts, log, id));
                    }
                    // Not shown: refused, sealed again as another entry, or
                    // from before we were given keys. The last can still be
                    // deleted, for those who can read it.
                    (Some(s), None) if s.is_accepted() && self.groups.open(store, e).is_none() => {
                        unreadable.push((e.entry().ts, id));
                    }
                    _ => {}
                }
            }
            if !unreadable.is_empty() {
                let gone = self.deletions_named(&log);
                found.extend(
                    unreadable
                        .into_iter()
                        .filter(|(_, id)| !gone.contains(id))
                        .map(|(ts, id)| (ts, log, id)),
                );
            }
        }
        found.sort_by(|a, b| b.cmp(a));
        Found {
            queue: found.into_iter().map(|(_, l, m)| (l, m)).collect(),
            wait,
        }
    }

    /// The messages our own deletions in `log` name.
    fn deletions_named(&self, log: &LogId) -> BTreeSet<EntryId> {
        let store = self.node.store();
        let me = self.identity();
        store
            .display_order(log)
            .unwrap_or_default()
            .iter()
            .filter_map(|id| store.get(id))
            .filter(|e| e.entry().kind == Kind::DELETE && e.entry().author == me)
            .filter_map(|e| match self.groups.open(store, e) {
                Some(Body::Delete(d)) => Some(d.target),
                _ => None,
            })
            .collect()
    }
}
