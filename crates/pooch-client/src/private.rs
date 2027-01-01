//! Private conversations (docs/protocol-outline.md, "The mailbox"). An app
//! sees them as conversations like all others: [`ChannelInfo`],
//! [`MessageItem`] and [`OutboxEntry`], with the same calls and events.
//! What only they have is in `private` of a conversation and of a message,
//! in [`PrivateNotes`], and in three calls more.
//!
//! As long as the switch is off, none of this happens: direct messages go
//! the way they always did. With it on, they still do if an agent is in
//! them.

use std::collections::BTreeSet;

use pooch_core::CoreError;
use pooch_core::mail::letter::Content;
use pooch_core::mail::{
    CantWrite, Forgotten, Page, PrivateMessage, PrivateState, PrivateTrouble, PrivateView, Shown,
    Unsent, switch,
};
use pooch_core::member::MemberCore;
use pooch_core::send::{Draft, Target};
use pooch_wire::{Hash, IdentityId};

use crate::convert::{gone_entry, hex, parse_id, person};
use crate::types::*;
use crate::{Actor, At, Community};

/// Items of private conversations have numbers from here on, so that one
/// never means something else in the outbox of the channels. (A number in
/// JavaScript is exact up to 2^53.)
const ITEMS: u64 = 1 << 52;
/// The core counts up to this. It stands for "many".
const MANY: u64 = 1000;

/// Whether people's direct messages here are private conversations. Off in
/// the product until the screens are finished.
pub fn private_messages() -> bool {
    switch::is_on()
}

/// "1 message", "3 messages".
fn so_many(n: u64, one: &str, more: &str) -> String {
    match n {
        1 => format!("1 {one}"),
        n if n >= MANY => format!("Many {more}"),
        n => format!("{n} {more}"),
    }
}

/// "Ana", "Ana and Bob", "Ana, Bob and Cleo".
fn names(core: &MemberCore, who: &[IdentityId]) -> String {
    let all: Vec<String> = who.iter().map(|w| person(core, w).name).collect();
    match all.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
        _ => all.concat(),
    }
}

fn standing(s: &PrivateState) -> Standing {
    match s {
        PrivateState::Sending(why) => Standing::Sending {
            waiting: why.unwrap_or_default().into(),
        },
        PrivateState::Sent => Standing::Sent,
        PrivateState::NotSent(why) => Standing::NotSent {
            reason: why.clone(),
        },
    }
}

/// What is under a conversation, and why nothing can be written there.
fn info(core: &MemberCore, talk: &Hash, v: &PrivateView) -> PrivateInfo {
    let others = v.people.len().saturating_sub(1);
    let gone = names(core, &v.gone);
    let cant_write = core.private_can_write(talk).err().map(|why| match why {
        CantWrite::YouAreOut => "You aren't in this community any more.".into(),
        CantWrite::NobodyLeft if others > 1 => {
            "Nobody else here is in this community any more, so you can't write.".into()
        }
        CantWrite::NobodyLeft => {
            format!("{gone} isn't in this community any more, so you can't write here.")
        }
        CantWrite::NotAPerson => "You can't write here.".into(),
        CantWrite::NeedsNewer => "Writing here needs a newer version of Pooch.".into(),
        CantWrite::Trouble(why) => CoreError::Private(why).to_string(),
    });
    let mut notes = Vec::new();
    if cant_write.is_none() {
        match v.gone.len() {
            0 => {}
            1 => notes.push(format!(
                "{gone} isn't in this community any more and gets nothing."
            )),
            _ => notes.push(format!(
                "{gone} aren't in this community any more and get nothing."
            )),
        }
        if !v.not_yet.is_empty() {
            let who = names(core, &v.not_yet);
            let opens = if v.not_yet.len() == 1 {
                "opens"
            } else {
                "open"
            };
            notes.push(format!("Your messages wait until {who} {opens} Pooch."));
        }
    }
    let missing = (v.missing > 0).then(|| {
        let n = so_many(v.missing, "message", "messages");
        format!("{n} in this conversation didn't reach this device.")
    });
    PrivateInfo {
        cant_write,
        notes,
        missing,
    }
}

/// The conversation as an app lists it.
fn channel(core: &MemberCore, talk: &Hash, people: &[IdentityId]) -> ChannelInfo {
    let none = Page {
        most: 0,
        before: None,
    };
    let v = core.private_view_of(talk, none);
    ChannelInfo {
        id: hex(talk),
        kind: ChannelKind::Dm,
        label: core.dm_label(people),
        name: String::new(),
        topic: String::new(),
        members: people.iter().map(|p| person(core, p)).collect(),
        parent: None,
        keys_ready: true,
        can_manage: false,
        can_moderate: false,
        private: Some(info(core, talk, &v)),
    }
}

/// A message.
fn message(core: &MemberCore, m: &PrivateMessage) -> MessageItem {
    let me = core.identity();
    let author = person(core, &m.author);
    let mine = m.author == me;
    let (text, deleted, note) = match &m.shown {
        Shown::Text(t) => (t.clone(), false, None),
        Shown::Deleted | Shown::DeletedHere => (String::new(), true, None),
        Shown::NoText => (
            String::new(),
            false,
            Some("The text of this message didn't arrive."),
        ),
        Shown::NeedsNewer => (
            String::new(),
            false,
            Some("This needs a newer version of Pooch."),
        ),
    };
    let note = note
        .or_else(|| {
            m.more
                .then_some("There is more in this message. Update Pooch to see it.")
        })
        .map(String::from);
    let whose = if mine {
        "Your device".into()
    } else {
        format!("{}'s device", author.name)
    };
    let mut details = Vec::new();
    if m.after_missing {
        details.push("Something before this message isn't on this device.".into());
    }
    if m.left_out_all > 0 {
        let n = so_many(m.left_out_all, "device", "devices");
        details.push(format!(
            "It wasn't sent to {n} of people here that had never opened Pooch."
        ));
    }
    let warning = if m.twice {
        Some(format!(
            "{whose} sent two different messages as the same one. Others may have got something else."
        ))
    } else if m.told_otherwise {
        Some(format!(
            "The server told {} something else than yours. The server or that device isn't honest.",
            whose.replacen("Your", "your", 1)
        ))
    } else {
        None
    };
    let reactions = m.reactions.iter().map(|(emoji, who)| Reaction {
        emoji: emoji.clone(),
        by: who.iter().map(|w| person(core, w)).collect(),
        mine: who.contains(&me),
    });
    MessageItem {
        id: hex(&m.id),
        ts: m.ts,
        text,
        edited: m.edited,
        deleted,
        removed_by: None,
        flagged: false,
        pending: false,
        reply_to: m.reply_to.as_ref().map(hex),
        mentions: Vec::new(),
        mentions_you: false,
        reactions: reactions.collect(),
        threads: Vec::new(),
        mine,
        trust: Vec::new(),
        files: Vec::new(),
        files_note: None,
        private: Some(PrivateMark {
            taken_back: m.shown == Shown::Deleted,
            arrived: m.arrived,
            state: m.state.as_ref().map(standing),
            change: m.change.as_ref().map(standing),
            note,
            warning,
            details,
        }),
        author,
    }
}

/// Something that isn't signed yet, as an entry of the outbox.
fn waiting(talk: &Hash, u: &Unsent) -> OutboxEntry {
    let mut e = gone_entry(u.item | ITEMS, hex(talk), OutboxKind::Other);
    let about = |id: &Hash| Some(MessageRef::Id(hex(id)));
    match &u.content {
        Content::Message { text, reply_to } => {
            e.kind = OutboxKind::Message;
            e.text = Some(text.clone());
            e.target = reply_to.as_ref().and_then(about);
        }
        Content::Edit { target, text } => {
            e.kind = OutboxKind::Edit;
            (e.target, e.text) = (about(target), Some(text.clone()));
        }
        Content::Delete { target } => {
            e.kind = OutboxKind::Delete;
            e.target = about(target);
        }
        Content::React { target, emoji, on } => {
            e.kind = OutboxKind::Reaction;
            (e.target, e.text) = (about(target), Some(emoji.clone()));
            e.reaction_on = Some(*on);
        }
        Content::Unknown { .. } => {}
    }
    e.queued_at = u.queued_ms;
    e.status = match standing(&u.state) {
        Standing::Sending { waiting } => OutboxStatus::Sending { waiting },
        Standing::NotSent { reason } => OutboxStatus::NotSent { reason },
        Standing::Sent => OutboxStatus::Discarded,
    };
    e
}

fn notes(core: &MemberCore) -> PrivateNotes {
    let u = core.private_unreadable();
    let mut lines = Vec::new();
    let mut line = |n: u64, one: &str, more: &str| {
        if n > 0 {
            lines.push(if n == 1 {
                format!("1 private message {one}")
            } else {
                format!("{n} private messages {more}")
            });
        }
    };
    line(
        core.private_missed(),
        "waited too long for this device and is gone.",
        "waited too long for this device and are gone.",
    );
    line(u.unopened, "couldn't be opened.", "couldn't be opened.");
    line(
        u.newer,
        "needs a newer version of Pooch.",
        "need a newer version of Pooch.",
    );
    line(
        u.refused,
        "came from somebody who wasn't in the community any more, and isn't shown.",
        "came from somebody who wasn't in the community any more, and aren't shown.",
    );
    line(
        core.private_undelivered(),
        "of yours didn't reach another device of yours in 90 days.",
        "of yours didn't reach another device of yours in 90 days.",
    );
    PrivateNotes {
        lines,
        trouble: core.private_trouble().map(|why| {
            let e = CoreError::Private(why);
            PrivateProblem {
                message: e.to_string(),
                action: e.action().into(),
                can_start_anew: why == PrivateTrouble::Damaged,
            }
        }),
    }
}

/// A direct message that goes the way it always did, although everybody in
/// it could use private messages: from before they were there. It isn't
/// shown any more.
pub(crate) fn is_old(core: &MemberCore, people: &[IdentityId]) -> bool {
    switch::is_on() && core.goes_private(people)
}

/// Like [`is_old`], for the conversation with this ID.
pub(crate) fn is_old_log(core: &MemberCore, log: &Hash) -> bool {
    let state = core.state();
    let people = state.dms.get(log);
    people.is_some_and(|p| is_old(core, p))
}

impl Actor {
    /// Everybody's private conversations, and those opened since the start.
    fn private_all(&self) -> Vec<(Hash, Vec<IdentityId>)> {
        if !switch::is_on() {
            return Vec::new();
        }
        let core = &self.s.core;
        let mut all: Vec<(Hash, Vec<IdentityId>)> = core
            .private_talks()
            .into_iter()
            .map(|t| (t.id, t.people))
            .collect();
        for (id, people) in &self.private.opened {
            if !all.iter().any(|(t, _)| t == id) {
                all.push((*id, people.clone()));
            }
        }
        all
    }

    /// The private conversations for the list.
    pub(crate) fn private_channels(&self) -> Vec<ChannelInfo> {
        let all = self.private_all().into_iter();
        let all = all.map(|(talk, people)| channel(&self.s.core, &talk, &people));
        all.collect()
    }

    /// The private conversation that `s` means: an ID, `dm-3fa2…` or
    /// `@name`. `None`: it means something else.
    pub(crate) fn private_talk(&self, s: &str) -> Option<Hash> {
        if !switch::is_on() {
            return None;
        }
        let (core, s) = (&self.s.core, s.trim());
        let all = self.private_all();
        if let Some(id) = parse_id(s) {
            return all.iter().any(|(t, _)| *t == id).then_some(id);
        }
        if let Some(start) = s.strip_prefix("dm-").filter(|h| h.len() >= 4) {
            let mut hits = all.iter().filter(|(t, _)| t.to_hex().starts_with(start));
            return hits.next().map(|t| t.0).filter(|_| hits.next().is_none());
        }
        let names = s.strip_prefix('@').map(|_| s)?;
        let Ok(others) = core.parse_people(names) else {
            // Somebody in it isn't a member any more: the name in the list.
            let parts = |s: &str| {
                let all = s.split(['@', ',']).map(|p| p.trim().to_lowercase());
                let all: BTreeSet<String> = all.filter(|p| !p.is_empty()).collect();
                all
            };
            let want = parts(names);
            let mut hits = all.iter().filter(|(_, p)| parts(&core.dm_label(p)) == want);
            return hits.next().map(|t| t.0).filter(|_| hits.next().is_none());
        };
        self.private_among(&others).or_else(|| {
            // (Always there, also before anything is written.)
            let [one] = others.as_slice() else {
                return None;
            };
            core.goes_private(&others).then(|| core.private_with(one))
        })
    }

    /// The conversation that has exactly these others in it.
    fn private_among(&self, others: &[IdentityId]) -> Option<Hash> {
        let me = self.s.core.identity();
        let want: BTreeSet<IdentityId> = others.iter().copied().chain([me]).collect();
        let all = self.private_all().into_iter();
        let mut same =
            all.filter(|(_, p)| p.iter().copied().collect::<BTreeSet<IdentityId>>() == want);
        same.next().map(|t| t.0)
    }

    /// Opens the private conversation with these people. `None`: this one
    /// goes the other way, because an agent is in it.
    pub(crate) fn private_open(
        &mut self,
        others: &[IdentityId],
    ) -> Result<Option<ChannelInfo>, ClientError> {
        let core = &mut self.s.core;
        let me = core.identity();
        let people: BTreeSet<IdentityId> = others.iter().copied().chain([me]).collect();
        let people: Vec<IdentityId> = people.into_iter().collect();
        if !switch::is_on() || !core.goes_private(&people) {
            return Ok(None);
        }
        let talk = match (self.private_among(others), others) {
            (Some(talk), _) => talk,
            (None, [one]) => self.s.core.private_with(one),
            (None, _) => self.s.core.private_start(others)?,
        };
        self.private.opened.insert(talk, people.clone());
        let info = channel(&self.s.core, &talk, &people);
        self.private.told.insert(talk, info.clone());
        Ok(Some(info))
    }

    pub(crate) fn private_page(
        &self,
        talk: &Hash,
        at: &At,
        limit: usize,
    ) -> Result<MessagePage, ClientError> {
        let core = &self.s.core;
        let v = core.private_view_of(
            talk,
            Page {
                most: usize::MAX,
                before: None,
            },
        );
        let all = v.messages.len();
        let place = |id: &String| {
            let mut ids = v.messages.iter();
            ids.position(|m| hex(&m.id).starts_with(id)).ok_or_else(|| {
                ClientError::not_found(
                    "There's no such message here.",
                    "Start from a message ID in this conversation.",
                )
            })
        };
        let limit = limit.max(1);
        let (start, end) = match at {
            At::End => (all.saturating_sub(limit), all),
            At::Before(id) => {
                let n = place(id)?;
                (n.saturating_sub(limit), n)
            }
            At::After(id) => {
                let n = place(id)? + 1;
                (n, (n + limit).min(all))
            }
            At::Around(id) => {
                let n = place(id)?.saturating_sub(limit / 2);
                let n = n.min(all.saturating_sub(limit));
                (n, (n + limit).min(all))
            }
        };
        let messages = v.messages[start..end].iter().map(|m| message(core, m));
        let pending = v.unsent.iter().chain(&v.changes);
        Ok(MessagePage {
            channel: channel(core, talk, &v.people),
            messages: messages.collect(),
            more_before: start > 0,
            more_after: end < all,
            hidden: 0,
            pending: if end == all {
                pending.map(|u| waiting(talk, u)).collect()
            } else {
                Vec::new()
            },
            thread: None,
            root: None,
            changes: Vec::new(),
            approvals: Vec::new(),
        })
    }

    /// A message of this conversation by the start of its ID.
    pub(crate) fn private_find(&self, talk: &Hash, prefix: &str) -> Result<Hash, ClientError> {
        let p = prefix.trim().to_ascii_lowercase();
        if let Some(id) = parse_id(&p) {
            return Ok(id);
        }
        let v = self.s.core.private_view_of(
            talk,
            Page {
                most: usize::MAX,
                before: None,
            },
        );
        let mut hits = v.messages.iter().filter(|m| hex(&m.id).starts_with(&p));
        match (hits.next(), hits.next()) {
            (Some(m), None) if p.len() >= 8 => Ok(m.id),
            _ => Err(ClientError::not_found(
                "There's no message with that ID in this conversation.",
                "Give at least 8 characters of an ID shown here.",
            )),
        }
    }

    /// Writes, changes, takes back or reacts.
    pub(crate) fn private_queue(
        &mut self,
        talk: &Hash,
        draft: Draft,
    ) -> Result<OutboxEntry, ClientError> {
        let early = || {
            ClientError::new(
                "private.not_out",
                "That message hasn't gone out yet.",
                "Wait until it has, then try again.",
            )
        };
        let core = &mut self.s.core;
        let content = match draft {
            Draft::Edit {
                target: Target::Queued(item),
                text,
            } => {
                core.private_rewrite(item & !ITEMS, &text)?;
                return Ok(self.private_entry(talk, item));
            }
            Draft::Delete {
                target: Target::Queued(item),
            } => {
                core.private_discard(item & !ITEMS)?;
                self.private_refresh(Some(*talk));
                return Ok(gone_entry(item, hex(talk), OutboxKind::Message));
            }
            Draft::Message { text, reply_to, .. } => Content::Message {
                text,
                reply_to: match reply_to {
                    None => None,
                    Some(Target::Entry(id)) => Some(id),
                    Some(Target::Queued(_)) => return Err(early()),
                },
            },
            Draft::Edit {
                target: Target::Entry(target),
                text,
            } => Content::Edit { target, text },
            Draft::Delete {
                target: Target::Entry(target),
            } => Content::Delete { target },
            Draft::React {
                target: Target::Entry(target),
                emoji,
                on,
            } => Content::React { target, emoji, on },
            Draft::React { .. } => return Err(early()),
            _ => {
                return Err(ClientError::new(
                    "private.not_here",
                    "That doesn't work in a private conversation.",
                    "Use a channel for it.",
                ));
            }
        };
        let item = core.private_write(talk, content)? | ITEMS;
        let entry = self.private_entry(talk, item);
        self.translate();
        // (Signed meanwhile: then its message is there, and it is done.)
        Ok(self.known.get(&item).cloned().unwrap_or(entry))
    }

    /// Where an item of this conversation stands, and remembers it.
    fn private_entry(&mut self, talk: &Hash, item: u64) -> OutboxEntry {
        let v = self.s.core.private_view_of(
            talk,
            Page {
                most: 0,
                before: None,
            },
        );
        let all = v.unsent.iter().chain(&v.changes);
        let found = all.map(|u| waiting(talk, u)).find(|e| e.item == item);
        let e = found.unwrap_or_else(|| gone_entry(item, hex(talk), OutboxKind::Message));
        self.known.insert(item, e.clone());
        e
    }

    /// Everything of private conversations that waits to be signed.
    pub(crate) fn private_outbox(&self) -> Vec<OutboxEntry> {
        let core = &self.s.core;
        let all = self.private_all().into_iter().flat_map(|(talk, _)| {
            let none = Page {
                most: 0,
                before: None,
            };
            let v = core.private_view_of(&talk, none);
            let all = v.unsent.iter().chain(&v.changes);
            all.map(|u| waiting(&talk, u)).collect::<Vec<_>>()
        });
        all.collect()
    }

    /// Tries an item again. False if it isn't a private one.
    pub(crate) fn private_retry(&mut self, item: u64) -> Result<bool, ClientError> {
        if item & ITEMS == 0 {
            return Ok(false);
        }
        self.s.core.private_retry(item & !ITEMS)?;
        self.private_refresh(None);
        Ok(true)
    }

    /// Throws an item away. False if it isn't a private one.
    pub(crate) fn private_discard(&mut self, item: u64) -> Result<bool, ClientError> {
        if item & ITEMS == 0 {
            return Ok(false);
        }
        self.s.core.private_discard(item & !ITEMS)?;
        self.private_refresh(None);
        Ok(true)
    }

    /// Where an item stands for whoever waits for it: "delivered" is the
    /// tick. `None` if it isn't a private one.
    pub(crate) fn private_status(&self, item: u64) -> Option<OutboxStatus> {
        if item & ITEMS == 0 {
            return None;
        }
        let all = self.private_outbox();
        if let Some(e) = all.into_iter().find(|e| e.item == item) {
            return Some(e.status);
        }
        let Some(OutboxStatus::Delivered { message_id }) = self.known.get(&item).map(|e| &e.status)
        else {
            return Some(OutboxStatus::Discarded);
        };
        let message_id = message_id.clone();
        let id = parse_id(&message_id)?;
        Some(match self.s.core.private_state(&id) {
            Some(PrivateState::Sending(_)) => OutboxStatus::Sent { message_id },
            Some(PrivateState::NotSent(reason)) => OutboxStatus::NotSent { reason },
            _ => OutboxStatus::Delivered { message_id },
        })
    }

    /// Tells about one message, new or changed.
    fn private_tell(&mut self, talk: &Hash, id: &Hash, new: bool) {
        let core = &self.s.core;
        let all = Page {
            most: usize::MAX,
            before: None,
        };
        let v = core.private_view_of(talk, all);
        let Some(m) = v.messages.iter().find(|m| m.id == *id) else {
            return;
        };
        let message = message(core, m);
        let channel = hex(talk);
        self.emit(if new && !message.deleted {
            Event::Message { channel, message }
        } else {
            Event::Edited { channel, message }
        });
    }

    /// A letter came, was signed or has its tick.
    pub(crate) fn private_news(&mut self, talk: &Hash, id: &Hash, sent: bool) {
        // The conversation first: nothing shows in one that isn't known.
        self.private_refresh_one(talk);
        let about = self.s.core.private_about(id).unwrap_or(*id);
        self.private_tell(talk, &about, about == *id && !sent);
        self.private_notes_changed();
    }

    /// An item was signed: from now on it is a message.
    pub(crate) fn private_signed(&mut self, item: u64, talk: &Hash, id: &Hash) {
        self.private_news(talk, id, false);
        let item = item | ITEMS;
        let mut e = self
            .known
            .get(&item)
            .cloned()
            .unwrap_or_else(|| gone_entry(item, hex(talk), OutboxKind::Message));
        e.status = OutboxStatus::Delivered {
            message_id: hex(id),
        };
        self.known.insert(item, e.clone());
        self.emit(Event::Outbox { item: e });
    }

    /// The conversation of a message, for an event that doesn't name it.
    pub(crate) fn private_home(&self, id: &Hash) -> Option<Hash> {
        self.s.core.private_talk_of(id)
    }

    fn private_refresh_one(&mut self, talk: &Hash) {
        let all = self.private_all().into_iter();
        let Some((_, people)) = all.into_iter().find(|(t, _)| t == talk) else {
            return;
        };
        let info = channel(&self.s.core, talk, &people);
        if self.private.told.get(talk) != Some(&info) {
            self.private.told.insert(*talk, info.clone());
            self.emit(Event::ChannelChanged { channel: info });
        }
    }

    fn private_notes_changed(&mut self) {
        let now = notes(&self.s.core);
        if self.private.notes != now {
            self.private.notes = now.clone();
            self.emit(Event::PrivateNotes { notes: now });
        }
    }

    /// Something about private conversations is different, and nobody said
    /// what: looks at them all, or at one.
    pub(crate) fn private_refresh(&mut self, only: Option<Hash>) {
        if !switch::is_on() {
            return;
        }
        // (None of them is there while they can't be opened.)
        let all: BTreeSet<Hash> = self.private_all().into_iter().map(|t| t.0).collect();
        let gone = self.private.told.keys().filter(|t| !all.contains(*t));
        for t in gone.copied().collect::<Vec<Hash>>() {
            self.private.told.remove(&t);
            self.emit(Event::ChannelGone { channel: hex(&t) });
        }
        let talks: Vec<Hash> = match only {
            Some(t) => vec![t],
            None => self.private_all().into_iter().map(|t| t.0).collect(),
        };
        for t in &talks {
            self.private_refresh_one(t);
        }
        self.private_notes_changed();
        let now = self.private_outbox();
        let was = self.known.iter().filter(|(n, e)| {
            let open = !matches!(
                e.status,
                OutboxStatus::Delivered { .. } | OutboxStatus::Discarded
            );
            *n & ITEMS != 0 && open && !now.iter().any(|e| e.item == **n)
        });
        let gone: Vec<OutboxEntry> = was
            .map(|(_, e)| OutboxEntry {
                status: OutboxStatus::Discarded,
                ..e.clone()
            })
            .collect();
        for e in now.into_iter().chain(gone) {
            if self.known.get(&e.item) != Some(&e) {
                self.known.insert(e.item, e.clone());
                self.emit(Event::Outbox { item: e });
            }
        }
        let channels = talks.iter().map(hex).collect();
        self.emit(Event::PrivateChanged { channels });
    }
}

/// What the app was last told.
#[derive(Default)]
pub(crate) struct Told {
    /// Conversations opened here in which nothing may be written yet.
    opened: std::collections::BTreeMap<Hash, Vec<IdentityId>>,
    told: std::collections::BTreeMap<Hash, ChannelInfo>,
    notes: PrivateNotes,
}

impl Community {
    /// What happened to private messages that isn't in any conversation.
    pub async fn private_notes(&self) -> Result<PrivateNotes, ClientError> {
        self.call(|a| notes(&a.s.core)).await
    }

    /// What deleting a message on this device only would mean. Ask before
    /// [`PrivateDo::DeleteHere`], and say it.
    pub async fn private_ask(
        &self,
        channel: &str,
        message: &str,
    ) -> Result<DeleteHere, ClientError> {
        let (channel, message) = (channel.to_string(), message.to_string());
        self.try_call(move |a| {
            let talk = a.private_here(&channel)?;
            let id = a.private_find(&talk, &message)?;
            Ok(match a.s.core.private_would_forget(&id) {
                Forgotten::NeverSent => DeleteHere::NeverSent,
                Forgotten::OnItsWay { to_others: true } => DeleteHere::OnItsWay,
                Forgotten::OnItsWay { to_others: false } => DeleteHere::OnItsWayToYours,
                Forgotten::OnlyHere => DeleteHere::OnlyHere,
            })
        })
        .await
    }

    /// Does what only private conversations have.
    pub async fn private_do(&self, what: PrivateDo) -> Result<(), ClientError> {
        self.try_call(move |a| {
            let talk = match &what {
                PrivateDo::DeleteHere { channel, .. }
                | PrivateDo::Retry { channel, .. }
                | PrivateDo::DropChange { channel, .. }
                | PrivateDo::Read {
                    channel: Some(channel),
                } => Some(a.private_here(channel)?),
                _ => None,
            };
            match (&what, talk) {
                (PrivateDo::DeleteHere { message, .. }, Some(talk)) => {
                    let id = a.private_find(&talk, message)?;
                    a.s.core.private_forget(&id)?;
                    a.private_tell(&talk, &id, false);
                }
                (PrivateDo::Retry { message, .. }, Some(talk)) => {
                    let id = a.private_find(&talk, message)?;
                    a.s.core.private_retry_letter(&id)?;
                    a.private_tell(&talk, &id, false);
                }
                (PrivateDo::DropChange { message, .. }, Some(talk)) => {
                    let id = a.private_find(&talk, message)?;
                    a.s.core.private_drop_change(&id)?;
                    a.private_tell(&talk, &id, false);
                }
                (PrivateDo::StartAnew, _) => a.s.core.private_start_anew()?,
                (_, talk) => a.s.core.private_noticed(talk.as_ref())?,
            }
            a.private_refresh(talk);
            Ok(())
        })
        .await
    }
}

impl Actor {
    fn private_here(&self, channel: &str) -> Result<Hash, ClientError> {
        self.private_talk(channel).ok_or_else(|| {
            ClientError::not_found(
                "That conversation isn't here.",
                "Look at the list of conversations.",
            )
        })
    }
}
