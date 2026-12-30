//! Searching messages on this device (spike 11).
//!
//! **In plain words.** A search looks through what this device already
//! holds and can read, and nothing else. It asks nobody, sends nothing, and
//! writes nothing down: no list of words on disk, no searches remembered.
//!
//! **How it stays right.** Results come from the same [`ChannelView`] that
//! shows a channel, so what a reader isn't shown can't be found: an edited
//! message has only its current text, a deleted or refused one isn't there.
//! Only the channels and DMs of [`MemberCore::channels`] are looked at, and
//! the tasks in them, checked again for every search. Changes still waiting
//! in the outbox count, as they do on screen: a message you deleted while
//! offline is gone from the results too.
//!
//! - A message that isn't confirmed yet ([`Hit::pending`]) is found by its
//!   text, not by its files: the reader isn't shown their names either.
//! - A message written around its author's removal ([`Hit::flagged`]) is
//!   folded away on screen, so a result doesn't show what it says.
//!
//! **What is kept in memory.** Opened messages and their text prepared for
//! comparing, from the first search until the community closes.
//! [`MemberCore::search_ready`] opens messages a few at a time, so that a
//! first search over a long history doesn't hold up chat. A channel is put
//! together again only when something in it changed, and everything is
//! opened again when the keys this device holds change.
//!
//! [`ChannelView`]: pooch_log::ChannelView

pub mod filter;
#[cfg(test)]
mod tests;
pub mod text;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::time::{Duration, Instant};

use pooch_log::{EntryStatus, Opened};
use pooch_wire::body::Body;
use pooch_wire::{EntryId, IdentityId, LogId};

use crate::member::MemberCore;
use crate::outbox::OutboxState;
use text::{Piece, Term, fold, hide_spoilers, mark, without_marks};

/// What to look for. Everything has to match.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Query {
    /// Words and phrases: all of them, in the text or a file's name.
    pub terms: Vec<Term>,
    /// Written by one of these people (empty: anybody).
    pub from: Vec<IdentityId>,
    /// In one of these channels or DMs, or a task in it (empty: anywhere).
    pub channels: Vec<LogId>,
    /// Has a file.
    pub files: bool,
}

impl Query {
    /// Nothing to look for.
    pub fn is_empty(&self) -> bool {
        self.terms.is_empty() && self.from.is_empty() && self.channels.is_empty() && !self.files
    }
}

/// A place in the results: the last one of a page. Results are ordered by
/// the time on the message, newest first, then by ID.
pub type Place = (u64, EntryId);

/// A message that was found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hit {
    /// The message.
    pub id: EntryId,
    /// The channel, DM or task it is in.
    pub log: LogId,
    /// The channel or DM (the same as `log` unless it is in a task).
    pub channel: LogId,
    /// The task's title, if it is in one.
    pub task: Option<String>,
    /// Who wrote it.
    pub author: IdentityId,
    /// When, by their clock (ms).
    pub ts: u64,
    /// Its text now, shortened around the first match. Empty if `flagged`.
    pub text: Vec<Piece>,
    /// The names of its files. Empty if `flagged` or `pending`.
    pub files: Vec<Vec<Piece>>,
    /// Edited.
    pub edited: bool,
    /// Written around its author's removal: readers have to ask to see it.
    pub flagged: bool,
    /// Not confirmed yet (spike 8).
    pub pending: bool,
}

/// One page of results.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Page {
    /// Newest first.
    pub hits: Vec<Hit>,
    /// How many messages match, on every page together.
    pub found: usize,
    /// More after the last of `hits`.
    pub more: bool,
    /// Messages on this device that it has no key for, where this search
    /// looked.
    pub unreadable: usize,
}

/// A message, ready to compare.
#[derive(Debug)]
struct Doc {
    id: EntryId,
    author: IdentityId,
    ts: u64,
    text: String,
    folded: String,
    /// File names, as shown and folded.
    files: Vec<(String, String)>,
    edited: bool,
    flagged: bool,
    pending: bool,
}

impl Doc {
    fn matches(&self, q: &Query, folded: &str) -> bool {
        (!q.files || !self.files.is_empty())
            && (q.from.is_empty() || q.from.contains(&self.author))
            && q.terms
                .iter()
                .all(|t| t.is_in(folded) || self.files.iter().any(|(_, f)| t.is_in(f)))
    }
}

/// One channel, DM or task.
#[derive(Debug, Default)]
struct Held {
    /// Opened bodies, so that putting the channel together again doesn't
    /// decrypt everything again.
    opened: HashMap<EntryId, Opened>,
    /// Entries looked at for `opened`, in the order they were stored.
    seen: usize,
    /// What `docs` was made from; `None` before the first time.
    made: Option<Made>,
    docs: Vec<Doc>,
    /// Tasks opened here, by title.
    tasks: Vec<(LogId, String)>,
    unreadable: usize,
}

#[derive(Debug, PartialEq, Eq)]
struct Made {
    entries: usize,
    standing: (usize, u64),
    statuses: Vec<Option<EntryStatus>>,
}

/// What searching needs. In memory only; empty until the first search.
#[derive(Debug, Default)]
pub(crate) struct Index {
    /// [`pooch_group::Engine::keys_changed`] when `logs` was opened.
    keys: u64,
    logs: BTreeMap<LogId, Held>,
}

/// Entries opened between two looks at the clock.
const AT_ONCE: usize = 32;

impl MemberCore {
    /// The channels and DMs this member reads now.
    fn readable(&self) -> Vec<LogId> {
        self.channels().iter().map(|c| c.id).collect()
    }

    /// Goes on getting ready to search, for about `budget`. False means:
    /// call again, after giving others a turn. Once it is true,
    /// [`MemberCore::search`] answers at once.
    pub fn search_ready(&mut self, budget: Duration) -> bool {
        let readable = self.readable();
        self.get_ready(&readable, Instant::now() + budget)
    }

    /// Searches. `before` is where the last page ended.
    pub fn search(&mut self, q: &Query, before: Option<Place>, limit: usize) -> Page {
        let readable = self.readable();
        while !self.get_ready(&readable, Instant::now() + Duration::from_secs(1)) {}
        self.search_in(&readable, q, before, limit)
    }

    /// True if messages in what this member reads were announced by the
    /// community and haven't reached this device yet.
    pub fn messages_missing(&self) -> bool {
        let readable = self.readable();
        let store = self.store();
        let Some(latest) = self.node.statements().max_by_key(|s| s.seq) else {
            return false;
        };
        latest
            .logs
            .iter()
            .filter(|l| {
                store
                    .channel_of(&l.log)
                    .is_some_and(|c| readable.contains(&c))
            })
            .any(|l| l.heads.iter().any(|h| !store.contains(h)))
    }

    /// Brings the index up to date. False if time ran out first.
    ///
    /// Only the first look at a channel stops for the clock. Channels that
    /// merely changed are all done at the end, in one go: otherwise a busy
    /// one could change again at every pause and never be ready.
    fn get_ready(&mut self, readable: &[LogId], until: Instant) -> bool {
        let keys = self.groups.engine().keys_changed();
        if self.search.keys != keys {
            // Some may open now that didn't, and the other way round.
            self.search = Index {
                keys,
                logs: BTreeMap::new(),
            };
        }
        let mut wanted: BTreeSet<LogId> = readable.iter().copied().collect();
        for channel in readable {
            if !self.bring_up(*channel, until) {
                return false;
            }
            let tasks: Vec<LogId> = self
                .search
                .logs
                .get(channel)
                .map(|h| h.tasks.iter().map(|t| t.0).collect())
                .unwrap_or_default();
            for t in tasks {
                wanted.insert(t);
                if !self.bring_up(t, until) {
                    return false;
                }
            }
        }
        // Channels this member was taken out of go from memory too.
        self.search.logs.retain(|l, _| wanted.contains(l));
        true
    }

    /// Opens what is new in one log and puts it together again if needed.
    fn bring_up(&mut self, log: LogId, until: Instant) -> bool {
        let store = self.node.store();
        let engine = self.groups.engine();
        let entries = store.entries_in(&log);
        let held = self.search.logs.entry(log).or_default();
        while held.seen < entries.len() {
            let to = entries.len().min(held.seen + AT_ONCE);
            for e in &entries[held.seen..to] {
                if let Some(o) = engine.open(store, e) {
                    held.opened.insert(e.id(), o);
                }
            }
            held.seen = to;
            if Instant::now() >= until {
                return false;
            }
        }
        let standing = store.standing();
        if let Some(m) = &mut held.made
            && m.entries == entries.len()
        {
            if m.standing == standing {
                return true;
            }
            // New statements rarely change anything about old messages.
            let same_people = m.standing.0 == standing.0;
            if same_people
                && entries
                    .iter()
                    .map(|e| store.status(&e.id()))
                    .eq(m.statuses.iter().cloned())
            {
                m.standing = standing;
                return true;
            }
        }
        let first = held.made.is_none();
        let view = store.channel_view_with(&log, &|e| {
            held.opened
                .get(&e.id())
                .cloned()
                .or_else(|| engine.open(store, e))
        });
        held.docs.clear();
        held.tasks.clear();
        held.unreadable = 0;
        if let Some(v) = view {
            held.unreadable = v.hidden_messages;
            let list = v.threads.into_iter();
            held.tasks = list
                .map(|t| (t.thread, crate::threads::safe_title(&t.title)))
                .collect();
            held.docs = v
                .messages
                .into_iter()
                .filter(|m| !m.deleted)
                .map(|m| Doc {
                    folded: fold(&m.text),
                    files: if m.pending {
                        Vec::new()
                    } else {
                        m.files
                            .iter()
                            .map(|a| pooch_files::name::safe_name(&a.name))
                            .map(|n| (n.clone(), fold(&n)))
                            .collect()
                    },
                    id: m.id,
                    author: m.author,
                    ts: m.ts,
                    text: m.text,
                    edited: m.edited,
                    flagged: m.flagged.is_some(),
                    pending: m.pending,
                })
                .collect();
        }
        held.made = Some(Made {
            entries: entries.len(),
            standing,
            statuses: entries.iter().map(|e| store.status(&e.id())).collect(),
        });
        !first || Instant::now() < until
    }

    /// Your edits (with the new text) and deletions (`None`) that wait to
    /// be sent: the screen already shows them.
    fn waiting_changes(&self) -> HashMap<EntryId, Option<String>> {
        let mut out = HashMap::new();
        for i in self.outbox.items() {
            if i.state != OutboxState::Queued {
                continue;
            }
            let (named, text) = match &i.body {
                Body::Delete(d) => (d.target, None),
                Body::Edit(e) => (e.target, Some(e.text.clone())),
                _ => continue,
            };
            let target = match i.target_item.map(|t| self.outbox.get(t)) {
                None => named,
                // Written about a message that was itself still waiting.
                Some(t) => match t.map(|t| &t.state) {
                    Some(OutboxState::Sent(id)) => *id,
                    _ => continue,
                },
            };
            if out.get(&target) != Some(&None) {
                out.insert(target, text);
            }
        }
        out
    }

    fn search_in(
        &self,
        readable: &[LogId],
        q: &Query,
        before: Option<Place>,
        limit: usize,
    ) -> Page {
        let mut page = Page::default();
        let changes = self.waiting_changes();
        let mut found: Vec<(Place, LogId, LogId, &Doc)> = Vec::new();
        for channel in readable {
            if !q.channels.is_empty() && !q.channels.contains(channel) {
                continue;
            }
            let Some(held) = self.search.logs.get(channel) else {
                continue;
            };
            for log in std::iter::once(channel).chain(held.tasks.iter().map(|t| &t.0)) {
                let Some(h) = self.search.logs.get(log) else {
                    continue;
                };
                page.unreadable += h.unreadable;
                if q.is_empty() {
                    continue;
                }
                for d in &h.docs {
                    let matches = match changes.get(&d.id) {
                        None => d.matches(q, &d.folded),
                        Some(None) => false,
                        Some(Some(text)) => d.matches(q, &fold(text)),
                    };
                    if matches {
                        found.push(((d.ts, d.id), *log, *channel, d));
                    }
                }
            }
        }
        page.found = found.len();
        found.retain(|(at, ..)| before.is_none_or(|b| *at < b));
        page.more = found.len() > limit;
        if page.more && limit > 0 {
            found.select_nth_unstable_by(limit - 1, |a, b| b.0.cmp(&a.0));
        }
        found.truncate(limit);
        found.sort_by_key(|f| std::cmp::Reverse(f.0));
        page.hits = found
            .into_iter()
            .map(|(_, log, channel, d)| {
                let waiting = changes.get(&d.id).and_then(Option::as_deref);
                Hit {
                    id: d.id,
                    log,
                    channel,
                    task: (log != channel).then(|| self.task_title(&channel, &log)),
                    author: d.author,
                    ts: d.ts,
                    text: if d.flagged {
                        Vec::new()
                    } else {
                        let text = hide_spoilers(waiting.unwrap_or(&d.text));
                        mark(&without_marks(&text), &q.terms)
                    },
                    files: if d.flagged {
                        Vec::new()
                    } else {
                        d.files.iter().map(|(n, _)| mark(n, &q.terms)).collect()
                    },
                    edited: d.edited || waiting.is_some(),
                    flagged: d.flagged,
                    pending: d.pending,
                }
            })
            .collect();
        page
    }

    fn task_title(&self, channel: &LogId, task: &LogId) -> String {
        self.search
            .logs
            .get(channel)
            .and_then(|h| h.tasks.iter().find(|t| t.0 == *task))
            .map(|t| t.1.clone())
            .unwrap_or_default()
    }

    /// What the index takes in memory, roughly: opened messages, their text
    /// and the text prepared for comparing (measurements in tests).
    #[cfg(test)]
    pub(crate) fn search_docs(&self) -> usize {
        self.search.logs.values().map(|h| h.docs.len()).sum()
    }
}
