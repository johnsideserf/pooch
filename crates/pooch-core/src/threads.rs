//! Threads and tasks (spike 12).
//!
//! **In plain words.** Anyone who may write in a channel or DM can start a
//! thread on a message there. It is a conversation of its own, read by the
//! people who read the channel. It becomes a **task** when someone says so,
//! by giving it a status: then it has a status, somebody it is assigned to
//! and a day it is due. The same people may change those.
//!
//! **On the wire** nothing is new: a thread is a `thread_open` entry, whose
//! ID is the thread's log, and a task is a thread with at least one
//! `task_set` in it. A `task_set` can change a status but not take it away
//! again, so a task can't go back to being a plain thread.
//!
//! **Not sent yet.** A thread started offline goes by a stand-in until it
//! is sent ([`crate::outbox::stand_in`]). Everything here takes either, and
//! shows changes to a task that are still waiting as if they were made.
//!
//! **A name that could mean two threads is never guessed**: titles can
//! repeat. [`MemberCore::thread`] then says which ones there are, with a
//! short ID each.

use std::collections::HashMap;

use pooch_auth::agent_access;
use pooch_log::{ChannelView, EntryStatus, TaskState};
use pooch_wire::body::{Body, TaskSet, TaskStatus};
use pooch_wire::{EntryId, IdentityId, LogId};

use crate::due::Day;
use crate::error::CoreError;
use crate::member::MemberCore;
use crate::outbox::{OutboxItem, OutboxState, stand_in};
use crate::send::{Draft, Posted, Target};

/// The longest title someone can give a thread.
pub const MAX_TITLE_CHARS: usize = 100;
/// A suggested title is no longer than this.
const SUGGESTED_CHARS: usize = 60;

/// A thread in a list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Thread {
    /// Its log, or the stand-in while it isn't sent.
    pub log: LogId,
    /// The channel or DM it is in.
    pub channel: LogId,
    /// The message it was started on.
    pub root: Target,
    /// Its title, made safe to show.
    pub title: String,
    /// Who started it.
    pub by: IdentityId,
    /// When, by their clock (ms).
    pub ts: u64,
    /// Its task, if it is one.
    pub task: Option<Task>,
    /// Messages in it that are still there.
    pub replies: usize,
    /// Who wrote the last of them, and when.
    pub last: Option<(IdentityId, u64)>,
    /// When someone else last wrote in it.
    pub others_ts: Option<u64>,
    /// When someone else last mentioned you in it.
    pub mention_ts: Option<u64>,
    /// You started it, or something you wrote in it is still there (from
    /// any of your devices): replies in it are for you (spike 13).
    pub joined: bool,
    /// Entries in it that this device can't read.
    pub hidden: usize,
    /// It hasn't been sent yet.
    pub waiting: bool,
    /// The stand-in it went by before it was sent, if that was in this
    /// session.
    pub was: Option<LogId>,
}

impl Thread {
    /// When something last happened in it.
    pub fn active_ts(&self) -> u64 {
        let said = self.last.map_or(0, |l| l.1);
        let changed = self.task.as_ref().map_or(0, |t| t.changed_ts);
        self.ts.max(said).max(changed)
    }
}

/// A task's fields as this device shows them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Task {
    /// Status.
    pub status: TaskStatus,
    /// Who it is assigned to.
    pub assignee: Option<IdentityId>,
    /// The entry that assigned it, once sent.
    pub assigned_in: Option<EntryId>,
    /// The day it is due.
    pub due: Option<Day>,
    /// When it last changed (ms).
    pub changed_ts: u64,
    /// Some of this is a change of yours that isn't sent yet.
    pub waiting: bool,
}

/// What a list needs to know of a thread's log.
#[derive(Clone, Debug, Default)]
struct Inside {
    task: Option<Task>,
    replies: usize,
    last: Option<(IdentityId, u64)>,
    others_ts: Option<u64>,
    mention_ts: Option<u64>,
    wrote: bool,
    hidden: usize,
}

/// A thread as its channel shows it.
#[derive(Clone, Debug)]
struct Opened {
    log: LogId,
    root: EntryId,
    title: String,
    by: IdentityId,
    ts: u64,
}

/// What a fold was made from. It still holds if nothing was added and
/// nothing that is there counts differently now.
#[derive(Clone, Debug)]
struct Made {
    entries: usize,
    standing: (usize, u64),
    keys: u64,
    statuses: Vec<Option<EntryStatus>>,
}

/// Folds kept in memory, so that a list of many threads doesn't open all of
/// them again whenever one changes.
#[derive(Debug, Default)]
pub(crate) struct Folds {
    channels: HashMap<LogId, (Made, Vec<Opened>)>,
    threads: HashMap<LogId, (Made, Inside)>,
}

/// A title someone typed, on one line and without hidden characters, or
/// refused in plain words.
pub fn check_title(title: &str) -> Result<String, CoreError> {
    let line = safe_title(title);
    if title.split_whitespace().next().is_none() || line == UNTITLED {
        return Err(CoreError::Cannot(
            "A thread needs a title.".into(),
            "Say in a few words what it is about.",
        ));
    }
    if title
        .split_whitespace()
        .map(|w| w.chars().count() + 1)
        .sum::<usize>()
        > MAX_TITLE_CHARS + 1
    {
        return Err(CoreError::Cannot(
            format!("That title is too long (at most {MAX_TITLE_CHARS} characters)."),
            "Make it shorter and put the rest in the thread.",
        ));
    }
    Ok(line)
}

const UNTITLED: &str = "Untitled thread";

/// Somebody else's title, made safe to show: one line, no hidden
/// characters, and no longer than a title may be.
pub fn safe_title(title: &str) -> String {
    // Joiners are part of some scripts' spelling and of emoji.
    let spelled = |c: char| matches!(c, '\u{200C}' | '\u{200D}' | '\u{FE0F}');
    let kept: String = title
        .chars()
        .map(|c| if c.is_whitespace() { ' ' } else { c })
        .filter(|&c| !c.is_control() && (spelled(c) || !pooch_auth::names::is_hidden(c)))
        .collect();
    let line = kept.split_whitespace().collect::<Vec<_>>().join(" ");
    let cut: String = line.chars().take(MAX_TITLE_CHARS).collect();
    if cut.chars().all(spelled) {
        UNTITLED.into()
    } else {
        cut.trim_end().into()
    }
}

/// A title to start from: the message's first line, without marks, cut
/// between words.
pub fn suggest_title(text: &str) -> String {
    let plain = crate::search::text::without_marks(&crate::search::text::hide_spoilers(text));
    let line = plain.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
    if line.trim().is_empty() {
        return "New thread".into();
    }
    let line = safe_title(line);
    if line.chars().count() <= SUGGESTED_CHARS {
        return line;
    }
    let cut: String = line.chars().take(SUGGESTED_CHARS).collect();
    let short = match cut.rsplit_once(' ') {
        Some((words, _)) if words.chars().count() >= SUGGESTED_CHARS / 2 => words,
        _ => cut.as_str(),
    };
    format!("{}…", short.trim_end())
}

impl Task {
    fn from_view(v: &ChannelView) -> Option<Task> {
        let t: &TaskState = v.task.as_ref()?;
        Some(Task {
            status: t.status,
            assignee: t.assignee,
            assigned_in: t.assigned_in,
            due: t.due.and_then(Day::from_wire),
            changed_ts: v.task_changes.iter().map(|c| c.ts).max().unwrap_or(0),
            waiting: false,
        })
    }
}

impl MemberCore {
    fn made(&self, log: &LogId) -> Made {
        let store = self.store();
        let entries = store.entries_in(log);
        Made {
            entries: entries.len(),
            standing: store.standing(),
            keys: self.groups.engine().keys_changed(),
            statuses: entries.iter().map(|e| store.status(&e.id())).collect(),
        }
    }

    /// Whether a fold made from `m` is still right. `Some(true)`: yes, but
    /// the community has said something since (so `m` can be renewed).
    fn holds(&self, log: &LogId, m: &Made) -> Option<bool> {
        let store = self.store();
        let entries = store.entries_in(log);
        if m.entries != entries.len() || m.keys != self.groups.engine().keys_changed() {
            return None;
        }
        let now = store.standing();
        if m.standing == now {
            return Some(false);
        }
        // A new membership entry can change who may delete what.
        (m.standing.0 == now.0
            && entries
                .iter()
                .map(|e| store.status(&e.id()))
                .eq(m.statuses.iter().cloned()))
        .then_some(true)
    }

    fn folds(&self) -> std::sync::MutexGuard<'_, Folds> {
        self.folds
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The threads a channel or DM shows, oldest first.
    fn opened_in(&self, channel: &LogId) -> Vec<Opened> {
        if let Some((m, list)) = self.folds().channels.get_mut(channel)
            && let Some(renew) = self.holds(channel, m)
        {
            if renew {
                m.standing = self.store().standing();
            }
            return list.clone();
        }
        let made = self.made(channel);
        let list: Vec<Opened> = self.view(channel).map_or_else(Vec::new, |v| {
            v.threads
                .into_iter()
                .map(|t| Opened {
                    log: t.thread,
                    root: t.root,
                    title: safe_title(&t.title),
                    by: t.by,
                    ts: t.ts,
                })
                .collect()
        });
        self.folds().channels.insert(*channel, (made, list.clone()));
        list
    }

    fn inside(&self, thread: &LogId) -> Inside {
        if let Some((m, inside)) = self.folds().threads.get_mut(thread)
            && let Some(renew) = self.holds(thread, m)
        {
            if renew {
                m.standing = self.store().standing();
            }
            return inside.clone();
        }
        let made = self.made(thread);
        let me = self.identity();
        let mut inside = Inside::default();
        if let Some(v) = self.view(thread) {
            inside.hidden = v.hidden;
            inside.task = Task::from_view(&v);
            for m in v.messages.iter().filter(|m| !m.deleted) {
                // One the community hasn't confirmed (spike 8) may still
                // turn out not to count: until then it isn't news.
                if m.pending && m.author != me {
                    continue;
                }
                inside.replies += 1;
                if inside.last.is_none_or(|l| l.1 <= m.ts) {
                    inside.last = Some((m.author, m.ts));
                }
                if m.author == me {
                    inside.wrote = true;
                } else {
                    inside.others_ts = inside.others_ts.max(Some(m.ts));
                    if m.mentions.contains(&me) {
                        inside.mention_ts = inside.mention_ts.max(Some(m.ts));
                    }
                }
            }
        }
        self.folds().threads.insert(*thread, (made, inside.clone()));
        inside
    }

    /// Lays changes of ours that wait to be sent over a task.
    fn with_waiting(&self, log: &LogId, mut task: Option<Task>) -> Option<Task> {
        for i in self.outbox.items() {
            let Body::TaskSet(t) = &i.body else { continue };
            if i.log != *log || i.state != OutboxState::Queued {
                continue;
            }
            let now = task.get_or_insert(Task {
                status: TaskStatus::Open,
                assignee: None,
                assigned_in: None,
                due: None,
                changed_ts: 0,
                waiting: true,
            });
            now.waiting = true;
            now.changed_ts = now.changed_ts.max(i.queued_ms);
            if let Some(s) = t.status {
                now.status = s;
            }
            if let Some(who) = t.assignee {
                now.assignee = who;
                now.assigned_in = None;
            }
            if let Some(due) = t.due {
                now.due = due.and_then(Day::from_wire);
            }
        }
        task
    }

    fn sent_thread(&self, channel: &LogId, o: Opened) -> Thread {
        let i = self.inside(&o.log);
        Thread {
            log: o.log,
            channel: *channel,
            root: Target::Entry(o.root),
            title: o.title,
            by: o.by,
            ts: o.ts,
            task: self.with_waiting(&o.log, i.task),
            replies: i.replies,
            last: i.last,
            others_ts: i.others_ts,
            mention_ts: i.mention_ts,
            joined: i.wrote || o.by == self.identity(),
            hidden: i.hidden,
            waiting: false,
            was: self.outbox.stood_in(&o.log),
        }
    }

    fn unsent(&self, i: &OutboxItem) -> Option<Thread> {
        let Body::ThreadOpen(t) = &i.body else {
            return None;
        };
        if matches!(i.state, OutboxState::Sent(_)) {
            return None;
        }
        let root = match i.target_item {
            None => Target::Entry(t.root),
            Some(item) => match self.outbox.get(item).map(|x| &x.state) {
                Some(OutboxState::Sent(e)) => Target::Entry(*e),
                _ => Target::Queued(item),
            },
        };
        let log = stand_in(&i.log, i.id);
        Some(Thread {
            log,
            channel: i.log,
            root,
            title: t.title.clone(),
            by: self.identity(),
            ts: i.queued_ms,
            task: self.with_waiting(&log, None),
            replies: 0,
            last: None,
            others_ts: None,
            mention_ts: None,
            joined: true,
            hidden: 0,
            waiting: true,
            was: None,
        })
    }

    /// The threads in a channel or DM this member reads, the one where
    /// something happened last first. Those of ours that aren't sent yet
    /// are there too.
    pub fn threads(&self, channel: &LogId) -> Vec<Thread> {
        if !self.channels().iter().any(|c| c.id == *channel) {
            return Vec::new();
        }
        self.threads_in(channel)
    }

    fn threads_in(&self, channel: &LogId) -> Vec<Thread> {
        let mut out: Vec<Thread> = self
            .opened_in(channel)
            .into_iter()
            .map(|o| self.sent_thread(channel, o))
            .collect();
        let queued = self.outbox.items().filter(|i| i.log == *channel);
        out.extend(queued.filter_map(|i| self.unsent(i)));
        out.sort_by_key(|t| std::cmp::Reverse((t.active_ts(), t.log)));
        out
    }

    /// One thread, by its log or stand-in, if this member reads it.
    pub fn thread_info(&self, log: &LogId) -> Option<Thread> {
        let log = self.outbox.current(log);
        if let Some(i) = self.outbox.unsent_thread(&log) {
            return self.unsent(i);
        }
        let channel = self.store().channel_of(&log)?;
        if channel == log || !self.channels().iter().any(|c| c.id == channel) {
            return None;
        }
        let o = self
            .opened_in(&channel)
            .into_iter()
            .find(|o| o.log == log)?;
        Some(self.sent_thread(&channel, o))
    }

    /// The threads a title or the start of an ID (6 or more characters)
    /// could mean, in what this member reads.
    pub fn find_threads(&self, key: &str) -> Vec<Thread> {
        let key = key.trim();
        let hex = key.to_ascii_lowercase();
        let by_id = hex.len() >= 6 && hex.bytes().all(|b| b.is_ascii_hexdigit());
        let mut out = Vec::new();
        for c in self.channels() {
            let hits = self
                .opened_in(&c.id)
                .into_iter()
                .filter(|o| o.title == key || (by_id && o.log.to_hex().starts_with(&hex)));
            out.extend(hits.map(|o| self.sent_thread(&c.id, o)));
            let queued = self.outbox.items().filter(|i| i.log == c.id);
            out.extend(
                queued
                    .filter_map(|i| self.unsent(i))
                    .filter(|t| t.title == key || (by_id && t.log.to_hex().starts_with(&hex))),
            );
        }
        out
    }

    /// Finds the one thread a title or the start of an ID means: its
    /// channel and its log. Refuses if there is more than one.
    pub fn thread(&self, key: &str) -> Result<(LogId, LogId), CoreError> {
        let hits = self.find_threads(key);
        match hits.as_slice() {
            [one] => Ok((one.channel, one.log)),
            [] => Err(CoreError::NotFound(format!(
                "There's no thread or task called \"{key}\"."
            ))),
            _ => Err(CoreError::Ambiguous(self.which(key, &hits))),
        }
    }

    /// "More than one …", with a line for each to choose from.
    pub fn which(&self, key: &str, hits: &[Thread]) -> String {
        let mut s = format!("More than one thread is called \"{key}\":");
        for t in hits {
            // Long enough to tell them apart.
            let id = t.log.to_hex();
            let alike = |n: usize| {
                let same = hits.iter().filter(|o| o.log.to_hex()[..n] == id[..n]);
                same.count() > 1
            };
            let len = (8..id.len()).find(|n| !alike(*n)).unwrap_or(id.len());
            s.push_str(&format!(
                "\n  {}  {} in {}, started by {}",
                &id[..len],
                t.title,
                self.log_label(&t.channel),
                self.who(&t.by)
            ));
        }
        s
    }

    /// Starts a thread on a message in a channel or DM, through the
    /// outbox. Returns what [`MemberCore::queue`] did, and the thread to
    /// write in, which works before it is sent.
    pub fn start_thread(
        &mut self,
        channel: LogId,
        root: Target,
        title: &str,
    ) -> Result<(Posted, LogId), CoreError> {
        let p = self.queue(
            channel,
            Draft::Thread {
                root,
                title: title.into(),
            },
        )?;
        let log = p.entry.unwrap_or_else(|| stand_in(&channel, p.item));
        Ok((p, log))
    }

    /// Opens a task through the outbox: a message that says so, a thread on
    /// it, and the status "open". Returns the status change's item and the
    /// thread.
    pub fn queue_task(
        &mut self,
        channel: LogId,
        title: &str,
    ) -> Result<(Posted, LogId), CoreError> {
        let title = check_title(title)?;
        self.check_not_thread(&channel)?;
        let m = self.queue(
            channel,
            Draft::Message {
                text: format!("Task: {title}"),
                reply_to: None,
                mentions: Vec::new(),
            },
        )?;
        let root = m.entry.map_or(Target::Queued(m.item), Target::Entry);
        let (_, log) = self.start_thread(channel, root, &title)?;
        let open = Draft::Task(TaskSet {
            status: Some(TaskStatus::Open),
            ..TaskSet::default()
        });
        Ok((self.queue(log, open)?, log))
    }

    fn check_not_thread(&self, log: &LogId) -> Result<(), CoreError> {
        let parent = self.store().channel_of(log);
        if self.outbox.unsent_thread(log).is_some() || parent.is_some_and(|c| c != *log) {
            return Err(CoreError::Cannot(
                "A thread can't be started inside another thread.".into(),
                "Start it on a message in the channel.",
            ));
        }
        Ok(())
    }

    /// Fails unless a thread can be started on `root` in `log`: a message
    /// there, sent or still queued.
    pub(crate) fn check_root(&self, log: &LogId, root: Target) -> Result<(), CoreError> {
        self.check_not_thread(log)?;
        let there = match root {
            Target::Queued(i) => self
                .outbox
                .get(i)
                .is_some_and(|i| i.log == *log && matches!(i.body, Body::Message(_))),
            Target::Entry(e) => self.view(log).is_some_and(|v| {
                let mut all = v.messages.iter();
                all.any(|m| m.id == e && !m.deleted && !m.pending)
            }),
        };
        if there {
            Ok(())
        } else {
            Err(CoreError::Cannot(
                "That message isn't there any more.".into(),
                "Start the thread on another message.",
            ))
        }
    }

    /// Whether `who` reads a channel or DM: a member with access, and for
    /// an agent, one its owner and the admins let read there.
    pub fn may_read(&self, who: &IdentityId, channel: &LogId) -> bool {
        let state = self.state();
        state.is_member(who)
            && state.may_access(who, channel)
            && agent_access(self.store().membership(), &state, who, channel).is_none_or(|a| a.read)
    }

    /// Fails with a plain refusal unless a change to a task makes sense.
    /// (Whether we may write there at all was checked before.)
    pub(crate) fn check_task(&self, log: &LogId, t: &TaskSet) -> Result<(), CoreError> {
        let Some(thread) = self.thread_info(log) else {
            return Err(CoreError::Cannot(
                "Only a thread can be a task.".into(),
                "Start a thread on a message first.",
            ));
        };
        if t.status.is_none() && t.assignee.is_none() && t.due.is_none() {
            return Err(CoreError::Cannot(
                "There's nothing to change.".into(),
                "Say what: the status, who it's for or when it's due.",
            ));
        }
        if thread.task.is_none() && t.status.is_none() {
            return Err(CoreError::Cannot(
                "That thread isn't a task.".into(),
                "Make it a task first, by giving it a status.",
            ));
        }
        if let Some(Some(who)) = &t.assignee
            && !self.may_read(who, &thread.channel)
        {
            return Err(CoreError::Cannot(
                format!(
                    "{} can't read {}, so this can't be assigned to them.",
                    self.label(who),
                    self.log_label(&thread.channel)
                ),
                "Pick someone who is in it.",
            ));
        }
        if let Some(Some(due)) = t.due
            && Day::from_wire(due).is_none_or(|d| d.to_wire() != due)
        {
            return Err(CoreError::Cannot(
                "That isn't a date.".into(),
                "Write it as year-month-day, for example 2027-01-05.",
            ));
        }
        Ok(())
    }
}
