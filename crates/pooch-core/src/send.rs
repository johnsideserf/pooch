//! Posting through the outbox (spike 5): queueing, the send loop, retry
//! and discard. The rules are in [`crate::outbox`]; this module runs them
//! inside a [`MemberCore`].

use std::collections::BTreeSet;

use pooch_auth::MemberStatus;
use pooch_group::Blocked;
use pooch_wire::body::{Body, Delete, Edit, Message, React, TaskSet, ThreadOpen};
use pooch_wire::file::Attachment;
use pooch_wire::{EntryId, IdentityId, LogId};

use crate::entries::next_seq;
use crate::error::CoreError;
use crate::group::Kill;
use crate::member::{AuthState, CoreEvent, MemberCore};
use crate::outbox::{OutboxItem, OutboxState, PLACEHOLDER, Waiting, stand_in, with_target};

/// What a post refers to: a message already sent, or one still queued
/// here (by outbox item number).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    /// A stored message.
    Entry(EntryId),
    /// An item in this device's outbox.
    Queued(u64),
}

/// Something to post.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Draft {
    /// A message, maybe a reply.
    Message {
        /// The text.
        text: String,
        /// The message it replies to.
        reply_to: Option<Target>,
        /// Members it mentions (they get a mention badge). Each must be a
        /// current member.
        mentions: Vec<IdentityId>,
    },
    /// New text for one of your messages.
    Edit {
        /// The message.
        target: Target,
        /// The new text.
        text: String,
    },
    /// Delete one of your messages, or as a moderator or above anyone's in
    /// a channel (spike 10).
    Delete {
        /// The message.
        target: Target,
    },
    /// Add or remove a reaction.
    React {
        /// The message.
        target: Target,
        /// The emoji.
        emoji: String,
        /// `true` adds, `false` removes.
        on: bool,
    },
    /// Change a task's fields (in its thread).
    Task(TaskSet),
    /// Start a thread on a message (in its channel or DM; spike 12). See
    /// [`MemberCore::start_thread`].
    Thread {
        /// The message.
        root: Target,
        /// The title.
        title: String,
    },
    /// An `approval_request` or `approval_response` (spike 7; see
    /// [`crate::approvals`]). Other bodies are refused.
    Approval(Body),
}

/// What [`MemberCore::queue`] did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Posted {
    /// The outbox item (for an edit or delete of an unsent message: that
    /// message's item, changed in place).
    pub item: u64,
    /// Set if it was sealed and handed to sync straight away.
    pub entry: Option<EntryId>,
}

/// The most a post may take (its text, whom it mentions and what it says
/// about its files). An entry has to fit in one frame of 30 KiB
/// (`pooch_transport::MAX_FRAME`); the rest is for what is around it.
pub const MAX_BODY_BYTES: usize = 26 * 1024;

/// Refuses what could never be sent for its size.
fn check_size(body: &Body) -> Result<(), CoreError> {
    if body.encode().len() <= MAX_BODY_BYTES {
        return Ok(());
    }
    Err(CoreError::Cannot(
        "That message is too long to send.".into(),
        "Split it into several messages, or attach it as a text file.",
    ))
}

enum Step {
    Sent,
    Wait(Waiting),
    Failed,
}

impl MemberCore {
    /// Queues a post. Fails only if it could never be sent (no such
    /// channel, or you may not post there), never for being offline or
    /// for keys that aren't ready: then it waits in the outbox.
    pub fn queue(&mut self, log: LogId, draft: Draft) -> Result<Posted, CoreError> {
        self.queue_message(log, draft, Vec::new())
    }

    /// [`MemberCore::queue`], with files already kept in the profile (see
    /// [`MemberCore::queue_with_files`]).
    pub(crate) fn queue_message(
        &mut self,
        log: LogId,
        draft: Draft,
        files: Vec<Attachment>,
    ) -> Result<Posted, CoreError> {
        // It may name a thread as it was known before it was sent.
        let log = self.outbox.current(&log);
        self.check_post(&log)?;
        if !files.is_empty() && !matches!(draft, Draft::Message { .. }) {
            return Err(CoreError::Rejected("only a message can have files".into()));
        }
        if (matches!(draft, Draft::Thread { .. }) || self.store().is_unstarted(&log))
            && !self.has_room()
        {
            return Err(CoreError::Cannot(
                crate::outbox::NO_ROOM.into(),
                "Go on in one that's already there. Everything else works as before.",
            ));
        }
        let now = (self.clock)();
        let resolve = |core: &MemberCore, t: Target| -> Result<(EntryId, Option<u64>), CoreError> {
            match t {
                Target::Entry(e) => Ok((e, None)),
                Target::Queued(i) => match core.outbox.get(i).map(|x| &x.state) {
                    Some(OutboxState::Sent(e)) => Ok((*e, None)),
                    Some(OutboxState::Queued) => Ok((PLACEHOLDER, Some(i))),
                    Some(OutboxState::NotSent(_)) => Err(CoreError::Cannot(
                        "That message wasn't sent, so it can't be changed yet.".into(),
                        "Retry or discard it first (`pooch outbox`).",
                    )),
                    None => Err(CoreError::NotFound(
                        "That message has left the outbox; refer to it by its message ID.".into(),
                    )),
                },
            }
        };
        let (body, target_item) = match draft {
            Draft::Message {
                text,
                reply_to,
                mentions,
            } => {
                if text.trim().is_empty() && files.is_empty() {
                    return Err(CoreError::NotFound("There's nothing to send.".into()));
                }
                let state = self.store().membership().state();
                if mentions
                    .iter()
                    .any(|m| !matches!(state.members.get(m), Some(MemberStatus::Member(_))))
                {
                    return Err(CoreError::NotFound(
                        "Someone mentioned there isn't a member any more.".into(),
                    ));
                }
                let (reply, t) = match reply_to {
                    Some(r) => {
                        let (e, t) = resolve(self, r)?;
                        (Some(e), t)
                    }
                    None => (None, None),
                };
                (
                    Body::Message(Message {
                        text,
                        mentions,
                        reply_to: reply,
                        files,
                    }),
                    t,
                )
            }
            Draft::Edit { target, text } => {
                if let Target::Queued(i) = target
                    && let Some(it) = self.unstarted(i, &log)
                    && let Body::Message(m) = &it.body
                {
                    // Not sent yet: just change it.
                    let mut it = it.clone();
                    it.body = Body::Message(Message { text, ..m.clone() });
                    check_size(&it.body)?;
                    self.outbox.put(it)?;
                    self.emit(CoreEvent::Outbox(i));
                    return Ok(Posted {
                        item: i,
                        entry: None,
                    });
                }
                let (e, t) = resolve(self, target)?;
                (Body::Edit(Edit { target: e, text }), t)
            }
            Draft::Delete { target } => {
                if let Target::Queued(i) = target
                    && self.unstarted(i, &log).is_some()
                {
                    self.discard(i)?;
                    return Ok(Posted {
                        item: i,
                        entry: None,
                    });
                }
                let (e, t) = resolve(self, target)?;
                // A queued one is ours.
                if t.is_none() {
                    self.check_delete(&log, &e)?;
                }
                (Body::Delete(Delete { target: e }), t)
            }
            Draft::React { target, emoji, on } => {
                let (e, t) = resolve(self, target)?;
                (
                    Body::React(React {
                        target: e,
                        emoji,
                        on,
                    }),
                    t,
                )
            }
            Draft::Task(t) => {
                self.check_task(&log, &t)?;
                (Body::TaskSet(t), None)
            }
            Draft::Thread { root, title } => {
                let title = crate::threads::check_title(&title)?;
                self.check_root(&log, root)?;
                let (root, t) = resolve(self, root)?;
                (Body::ThreadOpen(ThreadOpen { root, title }), t)
            }
            Draft::Approval(b) => match b {
                Body::ApprovalRequest(_) | Body::ApprovalResponse(_) => (b, None),
                _ => {
                    return Err(CoreError::Rejected(
                        "only approval bodies go through Draft::Approval".into(),
                    ));
                }
            },
        };
        check_size(&body)?;
        let item = self.outbox.push(log, body, target_item, now)?;
        self.emit(CoreEvent::Outbox(item));
        self.run_outbox()?;
        let entry = match self.outbox.get(item).map(|i| &i.state) {
            Some(OutboxState::Sent(e)) => Some(*e),
            _ => None,
        };
        Ok(Posted { item, entry })
    }

    /// A queued item in `log` whose sending hasn't started.
    fn unstarted(&self, item: u64, log: &LogId) -> Option<&OutboxItem> {
        self.outbox
            .get(item)
            .filter(|it| it.state == OutboxState::Queued && !self.sealed(it) && &it.log == log)
    }

    /// Whether an attempt to send it got as far as an entry. One that
    /// didn't (a crash, or keys that weren't ready) left nothing behind.
    fn sealed(&self, it: &OutboxItem) -> bool {
        let device = self.profile.device.public();
        it.attempt_seq
            .is_some_and(|seq| self.node.store().entry_by_seq(&device, seq).is_some())
    }

    /// Fails unless this member may post in `log` now (a plain refusal,
    /// before anything is queued).
    pub fn check_post(&self, log: &LogId) -> Result<(), CoreError> {
        self.check_in()?;
        let store = self.node.store();
        let state = store.membership().state();
        // A thread that isn't sent yet goes by its channel.
        let unsent = self.outbox.unsent_thread(log).map(|i| i.log);
        let log = unsent.as_ref().unwrap_or(log);
        let Some(kind) = pooch_group::group_of(store, &state, log) else {
            return Err(CoreError::NotFound(
                "There's no channel, DM or task like that here.".into(),
            ));
        };
        let channel = match kind {
            pooch_group::GroupKind::Channel(c) | pooch_group::GroupKind::Dm(c) => c,
        };
        let view = store.membership();
        let check = view.check_content(
            &self.identity(),
            &self.profile.device.public(),
            &view.heads(),
            &channel,
        );
        match check.verdict {
            pooch_auth::ContentVerdict::Invalid(r) => Err(CoreError::NotAllowed(format!(
                "You can't post in {}: {}.",
                self.log_label(log),
                crate::channels::content_reason_words(&r)
            ))),
            _ => Ok(()),
        }
    }

    /// Whether this person may start another thread or DM
    /// ([`pooch_log::LogLimits`]). The server would hold back what is
    /// written in it.
    fn has_room(&self) -> bool {
        let (me, device) = (self.identity(), self.profile.device.public());
        !self.no_room && self.node.may_start_a_log(&me, &device)
    }

    /// The outbox.
    pub fn outbox(&self) -> &crate::outbox::Outbox {
        &self.outbox
    }

    /// How long items may wait before they are marked "not sent".
    pub fn set_outbox_limit(&mut self, ms: u64) {
        self.outbox_limit_ms = ms;
    }

    /// Tries a "not sent" item again (it waits for another full limit).
    /// What was written in a thread goes with the thread, both ways.
    pub fn retry(&mut self, item: u64) -> Result<(), CoreError> {
        let Some(it) = self.outbox.get(item).cloned() else {
            return Err(CoreError::NotFound(
                "That message isn't in the outbox.".into(),
            ));
        };
        if !matches!(it.state, OutboxState::NotSent(_)) {
            return Ok(());
        }
        let mut again = vec![item];
        again.extend(self.outbox.unsent_thread(&it.log).map(|i| i.id));
        if matches!(it.body, Body::ThreadOpen(_)) {
            let inside = stand_in(&it.log, it.id);
            let items = self.outbox.items().filter(|i| i.log == inside);
            again.extend(items.map(|i| i.id));
        }
        for id in again {
            let Some(mut it) = self.outbox.get(id).cloned() else {
                continue;
            };
            if !matches!(it.state, OutboxState::NotSent(_)) {
                continue;
            }
            it.state = OutboxState::Queued;
            it.attempt_seq = None;
            it.queued_ms = (self.clock)();
            self.restart_uploads(&it);
            self.outbox.put(it)?;
            self.emit(CoreEvent::Outbox(id));
        }
        self.run_outbox()
    }

    /// Drops a queued or "not sent" item, and anything that refers to it.
    pub fn discard(&mut self, item: u64) -> Result<(), CoreError> {
        let Some(it) = self.outbox.get(item) else {
            return Ok(());
        };
        if matches!(it.state, OutboxState::Sent(_)) || self.sealed(it) {
            return Err(CoreError::Cannot(
                "That message has already gone out, so it can't be discarded.".into(),
                "Delete it instead.",
            ));
        }
        let mut doomed = vec![item];
        let mut i = 0;
        while i < doomed.len() {
            let t = doomed[i];
            // A thread takes what was written in it along.
            let inside = self
                .outbox
                .get(t)
                .filter(|x| matches!(x.body, Body::ThreadOpen(_)))
                .map(|x| stand_in(&x.log, x.id));
            for d in self.outbox.items() {
                if (d.target_item == Some(t) || Some(d.log) == inside)
                    && !doomed.contains(&d.id)
                    && !matches!(d.state, OutboxState::Sent(_))
                {
                    doomed.push(d.id);
                }
            }
            i += 1;
        }
        for d in doomed {
            if let Some(it) = self.outbox.remove(d)? {
                self.drop_files(&it);
            }
            self.emit(CoreEvent::Outbox(d));
        }
        Ok(())
    }

    fn set_waiting(&mut self, id: u64, w: Waiting) {
        if self.outbox.waiting.get(&id) != Some(&w) {
            self.outbox.waiting.insert(id, w);
            self.emit(CoreEvent::Outbox(id));
        }
    }

    fn fail(&mut self, mut it: OutboxItem, why: String) -> Result<(), CoreError> {
        it.state = OutboxState::NotSent(why);
        let id = it.id;
        self.outbox.put(it)?;
        self.emit(CoreEvent::Outbox(id));
        Ok(())
    }

    /// One pass over the outbox: notice what was sent before a crash,
    /// drop what the server confirmed, expire what waited too long, and
    /// send what can be sent, in order per log.
    pub(crate) fn run_outbox(&mut self) -> Result<(), CoreError> {
        if self.outbox.is_empty() {
            return Ok(());
        }
        let now = (self.clock)();
        let device = self.profile.device.public();
        let items: Vec<u64> = self.outbox.items().map(|i| i.id).collect();
        for id in items {
            // Looked up one by one: sending a thread moves others.
            let Some(it) = self.outbox.get(id).cloned() else {
                continue;
            };
            match it.state.clone() {
                OutboxState::Queued => {
                    // Sealed and stored before a crash, but not noted.
                    if let Some(seq) = it.attempt_seq
                        && let Some(e) = self.node.store().entry_by_seq(&device, seq)
                    {
                        self.note_sent(it.id, e)?;
                    } else if now.saturating_sub(it.queued_ms) >= self.outbox_limit_ms {
                        let why = self
                            .outbox
                            .waiting(it.id)
                            .cloned()
                            .unwrap_or(Waiting::Offline)
                            .expired(self.outbox_limit_ms);
                        self.fail(it, why)?;
                    } else if let Some(why) = self.upload_refused(&it) {
                        self.fail(it, why)?;
                    } else if self
                        .outbox
                        .unsent_thread(&it.log)
                        .is_some_and(|t| matches!(t.state, OutboxState::NotSent(_)))
                    {
                        self.fail(it, "Its thread wasn't started.".into())?;
                    }
                }
                OutboxState::Sent(e) => {
                    let needed = self
                        .outbox
                        .items()
                        .any(|d| d.target_item == Some(it.id) && d.state == OutboxState::Queued);
                    if self.acked(&e) && !needed {
                        self.outbox.remove(it.id)?;
                        self.emit(CoreEvent::Delivered {
                            item: it.id,
                            entry: e,
                        });
                    }
                }
                OutboxState::NotSent(_) => {}
            }
        }
        if !self.caught_up() || self.is_removing() {
            let w = if self.ended().is_some() {
                Waiting::Out
            } else if *self.auth() != AuthState::Ready {
                Waiting::Offline
            } else if self.is_removing() {
                Waiting::Removal
            } else {
                Waiting::CatchingUp
            };
            let queued: Vec<u64> = self
                .outbox
                .items()
                .filter(|i| i.state == OutboxState::Queued)
                .map(|i| i.id)
                .collect();
            for id in queued {
                self.set_waiting(id, w.clone());
            }
            return Ok(());
        }
        // Spike 9: messages whose files are still on their way step aside,
        // and so does whatever refers to them.
        let mut aside: BTreeSet<u64> = BTreeSet::new();
        for i in self.outbox.items() {
            let waits = i.target_item.is_some_and(|t| aside.contains(&t));
            if i.state == OutboxState::Queued && (waits || self.uploading(i)) {
                aside.insert(i.id);
            }
        }
        for id in &aside {
            let w = match self.outbox.get(*id).and_then(|i| i.target_item) {
                Some(t) if aside.contains(&t) => Waiting::Target,
                _ => Waiting::Uploading,
            };
            self.set_waiting(*id, w);
        }
        loop {
            let mut progressed = false;
            for id in self.outbox.heads(&aside) {
                match self.send_item(id)? {
                    Step::Sent | Step::Failed => progressed = true,
                    Step::Wait(w) => self.set_waiting(id, w),
                }
            }
            if !progressed {
                break;
            }
        }
        let heads = self.outbox.heads(&aside);
        let behind: Vec<u64> = self
            .outbox
            .items()
            .filter(|i| {
                i.state == OutboxState::Queued && !heads.contains(&i.id) && !aside.contains(&i.id)
            })
            .map(|i| i.id)
            .collect();
        for id in behind {
            let in_unsent = self
                .outbox
                .get(id)
                .is_some_and(|i| self.outbox.unsent_thread(&i.log).is_some());
            let w = if in_unsent {
                Waiting::Thread
            } else {
                Waiting::Earlier
            };
            self.set_waiting(id, w);
        }
        Ok(())
    }

    /// After the outbox was damaged: what the log has as sent is sent, and
    /// nobody is asked about it. Returns how many that were.
    pub(crate) fn find_sent(&mut self) -> Result<usize, CoreError> {
        let device = self.profile.device.public();
        let maybe = self.outbox.items();
        let maybe = maybe.filter(|i| matches!(i.state, OutboxState::NotSent(_)));
        let sent = maybe.filter_map(|i| {
            let e = self.node.store().entry_by_seq(&device, i.attempt_seq?)?;
            Some((i.id, e))
        });
        let sent: Vec<(u64, EntryId)> = sent.collect();
        for (id, e) in &sent {
            self.note_sent(*id, *e)?;
        }
        Ok(sent.len())
    }

    /// Notes that an item was sent, and tells about whatever moved with it.
    fn note_sent(&mut self, id: u64, entry: EntryId) -> Result<(), CoreError> {
        let moved = self.outbox.sent(id, entry)?;
        self.emit(CoreEvent::Outbox(id));
        for m in moved {
            self.emit(CoreEvent::Outbox(m));
        }
        Ok(())
    }

    fn send_item(&mut self, id: u64) -> Result<Step, CoreError> {
        let Some(mut it) = self.outbox.get(id).cloned() else {
            return Ok(Step::Failed);
        };
        let body = match it.target_item {
            None => it.body.clone(),
            Some(t) => match self.outbox.get(t).map(|x| x.state.clone()) {
                Some(OutboxState::Sent(e)) => with_target(&it.body, e),
                Some(OutboxState::Queued) => return Ok(Step::Wait(Waiting::Target)),
                _ => {
                    self.fail(it, "The message it refers to wasn't sent.".into())?;
                    return Ok(Step::Failed);
                }
            },
        };
        match self.groups.can_send(self.node.store(), &it.log, &body) {
            Ok(()) => {}
            Err(Blocked::NotInGroup | Blocked::NotCurrent | Blocked::NeedsUpdate) => {
                return Ok(Step::Wait(Waiting::Keys));
            }
            Err(Blocked::KeysLost) => return Ok(Step::Wait(Waiting::KeysLost)),
            Err(Blocked::PendingRemoval) => return Ok(Step::Wait(Waiting::Removal)),
            Err(Blocked::AgentsInARow) => return Ok(Step::Wait(Waiting::Person)),
            Err(Blocked::NotAllowed) => {
                let why = format!("You can no longer post in {}.", self.log_label(&it.log));
                self.fail(it, why)?;
                return Ok(Step::Failed);
            }
            Err(Blocked::UnknownLog) => {
                self.fail(it, "That channel or DM no longer exists.".into())?;
                return Ok(Step::Failed);
            }
        }
        // It may have been written offline, or a moment ago.
        if (matches!(body, Body::ThreadOpen(_)) || self.store().is_unstarted(&it.log))
            && !self.has_room()
        {
            return Ok(Step::Wait(Waiting::NoRoom));
        }
        // Reserve the seq durably, and note it on the item, before sealing:
        // after a crash, the store tells whether this attempt got out.
        let seq = next_seq(
            self.node.store(),
            &self.profile.device.public(),
            self.profile.config.next_seq,
        );
        self.profile.config.next_seq = seq + 1;
        self.profile.save_config()?;
        it.attempt_seq = Some(seq);
        self.outbox.put(it.clone())?;
        self.groups.maybe_kill(Kill::BeforeSeal)?;
        let now = (self.clock)();
        let entry =
            match self
                .groups
                .post_with_seq(&mut self.node, &self.profile, it.log, &body, now, seq)
            {
                Ok(e) => e,
                Err(CoreError::NotReady(_)) => return Ok(Step::Wait(Waiting::Keys)),
                Err(CoreError::NotAllowed(m)) | Err(CoreError::Rejected(m)) => {
                    self.fail(it, m)?;
                    return Ok(Step::Failed);
                }
                Err(e) => return Err(e),
            };
        // The entry is on disk before the outbox says "sent".
        self.persist()?;
        self.groups.maybe_kill(Kill::BeforeOutboxDone)?;
        self.note_sent(id, entry)?;
        Ok(Step::Sent)
    }
}
