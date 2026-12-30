//! Read models for channel and thread logs.
//!
//! A [`ChannelView`] folds a content log's accepted entries into what a
//! client shows: messages in display order with edits, deletes and
//! reactions applied, the threads opened in it, and (for a thread) its task
//! fields.
//!
//! Every "latest value" here is last-writer-wins over causal order: the
//! causally latest accepted writes win, and among concurrent ones the
//! highest entry ID. `ts` only orders the display.
//!
//! Sealed bodies (spike 4) are opened by the caller's `open` function
//! ([`CommunityStore::channel_view_with`]). The body rules a sealed entry
//! skipped at insert run here, in display order (which is topological):
//! an edit must target an earlier message by the same author, a delete one
//! by the same author or, outside DMs, be signed by a mod+
//! ([`CommunityStore::may_delete`]), a reaction or thread must
//! target an earlier message, and a task assignee must be a member at the
//! entry's `auth_heads`. An entry the reader can't open is counted in
//! [`ChannelView::hidden`] and otherwise left out; so is anything that
//! targets it.
//!
//! **Re-posts** (decided 21 Dec 2026). An author whose entry was
//! sealed on the losing side of a split brain seals it again on the
//! winning side, naming the first entry as its `origin` inside the sealed
//! plaintext. Readers fold every entry of one `(author, origin)` into one:
//! the first re-post in display order is shown; the origin and any later
//! re-posts are **superseded** (kept in the log, not shown, not counted as
//! hidden, whether or not this reader can open them). Anything that
//! targets a superseded entry (an edit, reaction, reply or thread) is
//! read as targeting the shown one. A re-post counts only if the origin,
//! when present, has the same author, and, when this reader can open
//! both, the same kind and body; otherwise it is shown as an entry of its
//! own.
//!
//! **Approvals** (spike 7). `approval_request` and `approval_response`
//! follow the rules in [`crate::approval`]; [`ChannelView::approvals`]
//! lists each request with its outcome.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use pooch_auth::ContentFlag;
use pooch_crypto::AeadAlg;
use pooch_wire::body::{Body, TaskStatus};
use pooch_wire::dag::LogGraph;
use pooch_wire::file::Attachment;
use pooch_wire::{EntryId, IdentityId, Kind, LogId, SignedEntry};

use crate::approval::ApprovalView;
use crate::error::{EntryStatus, LogRef};
use crate::store::CommunityStore;

/// A message as shown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MessageView {
    /// The message entry.
    pub id: EntryId,
    /// Author identity.
    pub author: IdentityId,
    /// Author's clock (display only).
    pub ts: u64,
    /// Current text (after the latest edit; empty if deleted).
    pub text: String,
    /// Edited at least once.
    pub edited: bool,
    /// Deleted (best-effort tombstone).
    pub deleted: bool,
    /// Spike 10: the deletion that counts, if it is deleted: the first in
    /// display order, so every reader names the same person. Someone other
    /// than the author is a moderator.
    pub deletion: Option<Deletion>,
    /// Set if the message was concurrent with its author's removal.
    pub flagged: Option<ContentFlag>,
    /// Spike 8: not yet anchored. The author was stopped, removed or
    /// revoked around the time they wrote it, and the statements that say
    /// whether the community saw it first haven't arrived. Nothing can
    /// edit, delete, react to or reply in a thread on it yet; it either
    /// settles as a normal message or disappears.
    pub pending: bool,
    /// The message replied to.
    pub reply_to: Option<EntryId>,
    /// Identities the message mentions (sorted, from the original post;
    /// an edit changes the text only; empty once deleted).
    pub mentions: Vec<IdentityId>,
    /// Files in the message (spike 9; from the original post, empty once
    /// deleted). What they say about themselves is the author's claim.
    pub files: Vec<Attachment>,
    /// Emoji → identities currently reacting with it (sorted).
    pub reactions: BTreeMap<String, Vec<IdentityId>>,
}

impl MessageView {
    /// The moderator who removed it; `None` if it is still there, or its
    /// author deleted it.
    pub fn removed_by(&self) -> Option<IdentityId> {
        self.deletion.map(|d| d.by).filter(|by| *by != self.author)
    }
}

/// Who deleted a message, and when (spike 10).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Deletion {
    /// The `delete` entry.
    pub id: EntryId,
    /// Who signed it.
    pub by: IdentityId,
    /// Their clock (display only).
    pub ts: u64,
}

/// A thread opened in a channel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThreadInfo {
    /// The thread's log ID (the `thread_open` entry ID).
    pub thread: LogId,
    /// The message it hangs off.
    pub root: EntryId,
    /// Title.
    pub title: String,
    /// Who opened it (spike 12).
    pub by: IdentityId,
    /// When, by their clock (display only).
    pub ts: u64,
}

/// A thread's task fields. A thread has them once someone sent a
/// `task_set` in it that sets something; until then it is a plain thread.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskState {
    /// Status (open until set).
    pub status: TaskStatus,
    /// Assignee.
    pub assignee: Option<IdentityId>,
    /// The `task_set` that decided the assignee, if one did (spike 12).
    pub assigned_in: Option<EntryId>,
    /// Due date as it was sent: ms since the Unix epoch at 00:00 UTC of
    /// the day meant.
    pub due: Option<u64>,
}

/// One accepted `task_set` (spike 12): what it asked for, whether or not a
/// later one replaced it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskChange {
    /// The `task_set` entry.
    pub id: EntryId,
    /// Who sent it.
    pub by: IdentityId,
    /// Their clock (display only).
    pub ts: u64,
    /// The new status, if it set one.
    pub status: Option<TaskStatus>,
    /// The new assignee (`Some(None)`: nobody), if it set one.
    pub assignee: Option<Option<IdentityId>>,
    /// The new due date (`Some(None)`: none), if it set one.
    pub due: Option<Option<u64>>,
}

/// A channel or thread log, folded for display.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChannelView {
    /// The log.
    pub log: LogRef,
    /// Messages in display order.
    pub messages: Vec<MessageView>,
    /// Threads opened in this log, in display order.
    pub threads: Vec<ThreadInfo>,
    /// Task fields, if any `task_set` was accepted (threads only).
    pub task: Option<TaskState>,
    /// Every accepted `task_set`, in display order (spike 12).
    pub task_changes: Vec<TaskChange>,
    /// Approval requests in display order, with their outcome (spike 7).
    pub approvals: Vec<ApprovalView>,
    /// Accepted entries whose sealed body this reader could not open (not
    /// counting superseded ones).
    pub hidden: usize,
    /// How many of those are messages (their kind is readable without the
    /// key), rather than edits, reactions and so on (spike 11).
    pub hidden_messages: usize,
    /// Accepted entries left out because a re-post of the same message is
    /// shown instead.
    pub superseded: usize,
}

/// A sealed body as a key holder opened it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Opened {
    /// The body.
    pub body: Body,
    /// For a re-post: the message's first entry.
    pub origin: Option<EntryId>,
}

/// Picks the last writer of each list of writes: causally latest, then
/// highest ID.
fn last_writers(graph: &LogGraph, writes: Vec<Vec<usize>>) -> Vec<Option<usize>> {
    let latest = graph.latest(writes).into_iter();
    latest
        .map(|w| w.into_iter().max_by_key(|&w| graph.id(w)))
        .collect()
}

/// The entry in the same log that this one is about.
fn target_of(body: &Body) -> Option<EntryId> {
    match body {
        Body::Edit(b) => Some(b.target),
        Body::Delete(b) => Some(b.target),
        Body::React(b) => Some(b.target),
        Body::ThreadOpen(b) => Some(b.root),
        Body::ApprovalResponse(b) => Some(b.request),
        _ => None,
    }
}

impl CommunityStore {
    /// Folds a channel or thread log for display, reading plaintext bodies
    /// only (sealed ones count as hidden). `None` if the log is unknown or
    /// blocked.
    pub fn channel_view(&self, log: &LogId) -> Option<ChannelView> {
        self.channel_view_with(log, &|_| None)
    }

    /// Folds a channel or thread log for display. `open` returns the body
    /// of a sealed entry, or `None` without the key. `None` if the log is
    /// unknown or blocked.
    pub fn channel_view_with(
        &self,
        log: &LogId,
        open: &dyn Fn(&SignedEntry) -> Option<Opened>,
    ) -> Option<ChannelView> {
        if self.log_status() != crate::LogStatus::Ok {
            return None;
        }
        let content = self.content_log(log)?;
        if matches!(content.log, LogRef::Keys(_) | LogRef::Membership) {
            return None;
        }
        let in_thread = matches!(content.log, LogRef::Thread { .. });
        let graph = &content.graph;
        let order = self.display_order(log)?;

        // Accepted entries in display order, opened where possible.
        let mut opened: Vec<(usize, Option<Opened>, EntryStatus)> = Vec::new();
        for id in &order {
            let Some(n) = graph.idx(id) else { continue };
            let Some(status) = self.status(id) else {
                continue;
            };
            let e = &content.entries[n];
            // Spike 8: pending messages are shown (marked), nothing else
            // pending is.
            let pending_message = status == EntryStatus::Pending && e.entry().kind == Kind::MESSAGE;
            if !status.is_accepted() && !pending_message {
                continue;
            }
            let f = e.entry();
            let o = if f.alg.aead == AeadAlg::None {
                Body::decode(f.kind, &f.body)
                    .ok()
                    .map(|body| Opened { body, origin: None })
            } else {
                open(e).filter(|o| o.body.kind() == f.kind)
            };
            opened.push((n, o, status));
        }

        // Re-posts: (author, origin) → the shown entry; the rest of each
        // set is superseded.
        let opened_at: HashMap<usize, usize> = opened
            .iter()
            .enumerate()
            .map(|(i, (n, _, _))| (*n, i))
            .collect();
        let body_at = |n: usize| opened_at.get(&n).and_then(|i| opened[*i].1.as_ref());
        let mut winner: BTreeMap<(IdentityId, EntryId), usize> = BTreeMap::new();
        let mut superseded_set: BTreeSet<usize> = BTreeSet::new();
        for (n, o, _) in opened.iter().filter(|(_, _, s)| s.is_accepted()) {
            let Some(Opened {
                body,
                origin: Some(origin),
            }) = o
            else {
                continue;
            };
            let author = content.entries[*n].author_identity();
            let first = graph.idx(origin);
            let sound = match first {
                Some(f) => {
                    content.entries[f].author_identity() == author
                        && f != *n
                        && body_at(f).is_none_or(|b| b.body == *body && b.origin.is_none())
                }
                None => true,
            };
            if !sound {
                continue;
            }
            match winner.get(&(author, *origin)) {
                Some(_) => {
                    superseded_set.insert(*n);
                }
                None => {
                    winner.insert((author, *origin), *n);
                    if let Some(f) = first {
                        superseded_set.insert(f);
                    }
                }
            }
        }
        // Any entry ID → the ID of the entry shown for it.
        let mut alias: HashMap<EntryId, EntryId> = HashMap::new();
        for ((_, origin), w) in &winner {
            alias.insert(*origin, graph.id(*w));
        }
        for (n, o, _) in &opened {
            if let Some(Opened {
                origin: Some(origin),
                ..
            }) = o
                && superseded_set.contains(n)
                && let Some(w) = alias.get(origin).copied()
            {
                alias.insert(graph.id(*n), w);
            }
        }
        let resolve = |t: &EntryId| alias.get(t).copied().unwrap_or(*t);

        // Which entries came after the one they are about. All at once: in a
        // long log somebody can make a single answer take long.
        let mut asked: Vec<(usize, usize)> = Vec::new();
        for (n, o, _) in &opened {
            if let Some(t) = o.as_ref().and_then(|o| target_of(&o.body)) {
                let shown = resolve(&t);
                let targets = std::iter::once(t).chain((shown != t).then_some(shown));
                asked.extend(targets.filter_map(|t| Some((graph.idx(&t)?, *n))));
            }
        }
        let in_order = graph.in_order(&asked);
        let before = |a: usize, b: usize| in_order.contains(&(a, b));

        // Readable, not superseded, passing the body rules.
        let mut accepted: Vec<(usize, Body, EntryStatus)> = Vec::new();
        let mut shown: HashMap<usize, (Kind, IdentityId)> = HashMap::new();
        // A message has no body rule, so a re-posted one is shown from the
        // start: something that targeted its first copy (and so comes
        // before the re-post) still finds it.
        for w in winner.values() {
            if let Some(o) = body_at(*w)
                && matches!(o.body, Body::Message(_))
            {
                shown.insert(*w, (Kind::MESSAGE, content.entries[*w].author_identity()));
            }
        }
        // Spike 12: messages this reader has no key for. A thread on one is
        // still a thread.
        let mut locked: BTreeSet<usize> = BTreeSet::new();
        let mut hidden = 0;
        let mut hidden_messages = 0;
        let mut superseded = 0;
        // Spike 7: approval requests shown so far, for their responses.
        let mut requests: HashMap<usize, pooch_wire::body::ApprovalRequest> = HashMap::new();
        let view = self.membership();
        for (n, o, status) in opened.iter().cloned() {
            if superseded_set.contains(&n) {
                superseded += 1;
                continue;
            }
            let e = &content.entries[n];
            let f = e.entry();
            let Some(Opened { body, .. }) = o else {
                hidden += 1;
                if f.kind == Kind::MESSAGE {
                    hidden_messages += 1;
                    locked.insert(n);
                }
                continue;
            };
            let author = e.author_identity();
            // A pending message is listed, but nothing can act on it.
            if status == EntryStatus::Pending {
                if matches!(body, Body::Message(_)) {
                    accepted.push((n, body, status));
                }
                continue;
            }
            // The shown message `t` resolves to, if it came before this
            // entry (through the entry it names, which may be superseded).
            let target = |t: &EntryId| -> Option<IdentityId> {
                let tn = graph.idx(&resolve(t))?;
                let named = graph.idx(t).unwrap_or(tn);
                match shown.get(&tn) {
                    Some((Kind::MESSAGE, who)) if before(named, n) || before(tn, n) => Some(*who),
                    _ => None,
                }
            };
            let ok = match &body {
                Body::Message(_) => true,
                Body::Edit(b) => target(&b.target) == Some(author),
                Body::Delete(b) => target(&b.target)
                    .is_some_and(|who| self.may_delete(log, &author, &f.auth_heads, &who)),
                Body::React(b) => target(&b.target).is_some(),
                // Nothing posted in a thread inside a thread is ever valid
                // (it has no channel), so there are none.
                Body::ThreadOpen(b) => {
                    !in_thread
                        && (target(&b.root).is_some()
                            || graph
                                .idx(&b.root)
                                .is_some_and(|r| locked.contains(&r) && before(r, n)))
                }
                Body::TaskSet(b) => {
                    in_thread
                        && match &b.assignee {
                            Some(Some(who)) => {
                                self.membership().state_at(&f.auth_heads).is_member(who)
                            }
                            _ => true,
                        }
                }
                Body::ApprovalRequest(b) => {
                    let is_agent = view.identities().agent_of(view.graph(), &author).is_some();
                    let ok = crate::approval::request_rule(b, is_agent).is_ok();
                    if ok {
                        requests.insert(n, b.clone());
                    }
                    ok
                }
                Body::ApprovalResponse(b) => graph
                    .idx(&resolve(&b.request))
                    .filter(|&rn| before(rn, n))
                    .and_then(|rn| requests.get(&rn))
                    .is_some_and(|req| {
                        let role = view.state_at(&f.auth_heads).role(&author);
                        crate::approval::response_rule(req, b, &author, role, f.ts).is_ok()
                    }),
                _ => false,
            };
            if ok {
                shown.insert(n, (f.kind, author));
                accepted.push((n, body, status));
            }
        }

        let mut edits: BTreeMap<EntryId, Vec<usize>> = BTreeMap::new();
        let mut deleted: BTreeMap<EntryId, Deletion> = BTreeMap::new();
        // (target, emoji, author) → react writes.
        let mut reacts: BTreeMap<(EntryId, String, IdentityId), Vec<usize>> = BTreeMap::new();
        let mut status_w: Vec<usize> = Vec::new();
        let mut assignee_w: Vec<usize> = Vec::new();
        let mut due_w: Vec<usize> = Vec::new();
        let mut threads = Vec::new();
        let mut task_changes = Vec::new();
        for (n, body, _) in &accepted {
            let author = content.entries[*n].author_identity();
            match body {
                Body::Edit(b) => edits.entry(resolve(&b.target)).or_default().push(*n),
                Body::Delete(b) => {
                    deleted.entry(resolve(&b.target)).or_insert(Deletion {
                        id: graph.id(*n),
                        by: author,
                        ts: content.entries[*n].entry().ts,
                    });
                }
                Body::React(b) => reacts
                    .entry((resolve(&b.target), b.emoji.clone(), author))
                    .or_default()
                    .push(*n),
                // A thread's log is its first `thread_open` entry, also
                // when a re-post is the one shown.
                Body::ThreadOpen(b) => threads.push(ThreadInfo {
                    thread: body_at(*n)
                        .and_then(|o| o.origin)
                        .unwrap_or_else(|| graph.id(*n)),
                    root: resolve(&b.root),
                    title: b.title.clone(),
                    by: author,
                    ts: content.entries[*n].entry().ts,
                }),
                Body::TaskSet(b) => {
                    if b.status.is_some() || b.assignee.is_some() || b.due.is_some() {
                        task_changes.push(TaskChange {
                            id: graph.id(*n),
                            by: author,
                            ts: content.entries[*n].entry().ts,
                            status: b.status,
                            assignee: b.assignee,
                            due: b.due,
                        });
                    }
                    if b.status.is_some() {
                        status_w.push(*n);
                    }
                    if b.assignee.is_some() {
                        assignee_w.push(*n);
                    }
                    if b.due.is_some() {
                        due_w.push(*n);
                    }
                }
                _ => {}
            }
        }
        let accepted_at: HashMap<usize, usize> = accepted
            .iter()
            .enumerate()
            .map(|(i, (n, _, _))| (*n, i))
            .collect();
        let body_of = |n: usize| accepted_at.get(&n).map(|i| &accepted[*i].1);
        // Message → emoji → who reacts with it now (sorted, as `reacts` is).
        let mut reacting: HashMap<EntryId, BTreeMap<String, Vec<IdentityId>>> = HashMap::new();
        let (reacts, writes): (Vec<_>, Vec<_>) = reacts.into_iter().unzip();
        for ((target, emoji, who), last) in reacts.iter().zip(last_writers(graph, writes)) {
            if let Some(Body::React(r)) = last.and_then(body_of)
                && r.on
            {
                let of = reacting.entry(*target).or_default();
                of.entry(emoji.clone()).or_default().push(*who);
            }
        }

        let (edited, writes): (Vec<_>, Vec<_>) = edits.into_iter().unzip();
        let edits = edited.into_iter().zip(last_writers(graph, writes));
        let edits: HashMap<EntryId, Option<usize>> = edits.collect();

        let mut messages = Vec::new();
        for (n, body, status) in &accepted {
            let Body::Message(m) = body else { continue };
            let id = graph.id(*n);
            let edit = edits.get(&id).copied().flatten();
            let deletion = deleted.get(&id).copied();
            let is_deleted = deletion.is_some();
            let text = if is_deleted {
                String::new()
            } else {
                match edit.and_then(body_of) {
                    Some(Body::Edit(e)) => e.text.clone(),
                    _ => m.text.clone(),
                }
            };
            messages.push(MessageView {
                id,
                author: content.entries[*n].author_identity(),
                ts: content.entries[*n].entry().ts,
                text,
                edited: edit.is_some(),
                deleted: is_deleted,
                deletion,
                flagged: match status {
                    EntryStatus::Flagged(f) => Some(*f),
                    _ => None,
                },
                pending: *status == EntryStatus::Pending,
                reply_to: m.reply_to.as_ref().map(resolve),
                mentions: if is_deleted {
                    Vec::new()
                } else {
                    m.mentions.clone()
                },
                files: if is_deleted {
                    Vec::new()
                } else {
                    m.files.clone()
                },
                reactions: reacting.remove(&id).unwrap_or_default(),
            });
        }

        let mut approvals: Vec<ApprovalView> = Vec::new();
        for (n, body, _) in &accepted {
            let e = &content.entries[*n];
            match body {
                Body::ApprovalRequest(b) => approvals.push(ApprovalView::new(
                    graph.id(*n),
                    e.author_identity(),
                    e.entry().ts,
                    b,
                )),
                Body::ApprovalResponse(b) => {
                    let req = resolve(&b.request);
                    if let Some(v) = approvals.iter_mut().find(|v| v.id == req) {
                        v.answer(e.author_identity(), graph.id(*n), b.approve);
                    }
                }
                _ => {}
            }
        }

        let last = last_writers(graph, vec![status_w, assignee_w, due_w]);
        let task = if last.iter().all(Option::is_none) {
            None
        } else {
            let status = match last[0].and_then(body_of) {
                Some(Body::TaskSet(t)) => t.status.unwrap_or(TaskStatus::Open),
                _ => TaskStatus::Open,
            };
            let assignee = match last[1].and_then(body_of) {
                Some(Body::TaskSet(t)) => t.assignee.flatten(),
                _ => None,
            };
            let due = match last[2].and_then(body_of) {
                Some(Body::TaskSet(t)) => t.due.flatten(),
                _ => None,
            };
            Some(TaskState {
                status,
                assignee,
                assigned_in: last[1].map(|n| graph.id(n)),
                due,
            })
        };

        Some(ChannelView {
            log: content.log,
            messages,
            threads,
            task,
            task_changes,
            approvals,
            hidden,
            hidden_messages,
            superseded,
        })
    }
}
