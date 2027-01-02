//! The persistent outbox (spike 5): every message, edit, reaction and
//! task update a member writes goes here first.
//!
//! **In plain words.** Posting never fails because you're offline, your
//! encryption keys are catching up, or a removal is still going through.
//! The message is saved on this device straight away (it survives a crash
//! or a restart) and shows as "sending…". Pooch sends it as soon as it
//! safely can, in the order you wrote it within each channel. If it still
//! can't be sent after [`DEFAULT_LIMIT_MS`] (7 days), it is marked "not
//! sent" with the reason, and you can retry or discard it. Nothing is
//! dropped silently.
//!
//! **When is "safely"?** Only when this device is connected, has heard
//! the server's signed statement on this connection, and holds everything
//! it announced ([`crate::member::MemberCore::caught_up`]), and the
//! channel's keys are current with no removal pending
//! ([`pooch_group::Engine::sendable`]). The message is **sealed at send
//! time**, never when queued, so it always uses the newest epoch and
//! period key; while a removal is pending it waits, so it is never sealed
//! to an epoch that still includes the removed member.
//!
//! **Exactly once.** Before sealing, the item records the `seq` it will be
//! signed with (durably, after the profile's `next_seq`). After a crash,
//! if the store holds this device's entry with that `seq`, the item was
//! sent; otherwise nothing left the device and it is sealed again under a
//! new `seq`. A message sealed on a branch that later loses a fork is
//! re-posted by spike 4's re-post rule (same stable message ID, readers
//! show it once).
//!
//! **Edits and reactions to unsent messages.** An edit of a message that
//! hasn't started sending just rewrites it in place; deleting it discards
//! it. A reaction, reply or edit of a message already being sent waits for
//! it (it names the queued item, and the target is filled in at send).
//!
//! **Files** (spike 9). A message with files is sent once the server has
//! confirmed every piece of them ([`crate::files`]). Meanwhile it steps
//! aside: later messages in the same channel don't wait for it.
//!
//! **A thread that isn't sent yet** (spike 12). A thread's log is its
//! `thread_open` entry, which has no ID before it is sealed. What is
//! written in it meanwhile is queued under a stand-in ([`stand_in`]) and
//! waits. When the thread is sent, everything under the stand-in moves to
//! the real log in the same transaction that marks it as sent.
//!
//! Items leave the outbox once a server statement covers them.
//!
//! ## File
//!
//! `outbox.kv` in the member profile, a `pooch-store` [`KvStore`]
//! (owner-only: queued text is private until sealed):
//!
//! ```text
//! n            next item number (u64 BE)
//! o/<id:u64be> [id, log, kind, body, target_item / null, queued_ms,
//!               attempt_seq / null, state]
//! state = [0] queued / [1, entry] sent / [2, reason] not sent
//! ```

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use pooch_store::{KvOp, KvStore};
use pooch_wire::body::Body;
use pooch_wire::codec::{Dec, Enc};
use pooch_wire::{EntryId, Hash, Kind, LogId, WireError};

use crate::error::CoreError;

/// File name of the outbox in a member profile.
pub const FILE: &str = "outbox.kv";

/// How long a message may wait before it is marked "not sent".
pub const DEFAULT_LIMIT_MS: u64 = 7 * 24 * 60 * 60 * 1000;

/// Where an item stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OutboxState {
    /// Waiting to be sent ("sending…").
    Queued,
    /// Sealed, stored and handed to sync as this entry; waiting for the
    /// server to confirm (still "sending…").
    Sent(EntryId),
    /// Gave up: the reason, in plain words. Retry or discard.
    NotSent(String),
}

/// Why a queued item is still waiting (not saved: recomputed each step).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Waiting {
    /// Not connected to the community.
    Offline,
    /// Connected, still catching up.
    CatchingUp,
    /// This device's keys for the channel aren't current yet.
    Keys,
    /// This device has lost them.
    KeysLost,
    /// A member removal is going through.
    Removal,
    /// An earlier message in the same channel goes first.
    Earlier,
    /// The message it refers to hasn't been sent yet.
    Target,
    /// The thread it is written in hasn't been sent yet (spike 12).
    Thread,
    /// Its files are being uploaded (spike 9). Later messages don't wait
    /// for it.
    Uploading,
    /// We were removed or banned (spike 10). It goes out if we come back.
    Out,
    /// We are an agent, and agents have written often enough in a row.
    Person,
    /// It would start a thread or DM, and there is no room for one.
    NoRoom,
}

/// Why what waited isn't sent after the file was damaged.
const MAYBE_SENT: &str = "The file with your unsent messages was damaged, and Pooch can't tell whether this one went out. See if it is there before you send it again.";

/// What somebody reads who can't start a thread or DM.
pub(crate) const NO_ROOM: &str =
    "This community has no room for more threads or direct messages from you.";

impl Waiting {
    /// What to tell the user while it waits.
    pub fn words(&self) -> &'static str {
        match self {
            Waiting::Offline => "waiting to connect",
            Waiting::CatchingUp => "catching up with the community",
            Waiting::Keys => "waiting for this channel's encryption keys",
            Waiting::KeysLost => "this device has lost its keys for this conversation",
            Waiting::Removal => "waiting for a removal to go through",
            Waiting::Earlier => "waiting for an earlier message",
            Waiting::Target => "waiting for the message it refers to",
            Waiting::Thread => "waiting for its thread to start",
            Waiting::Uploading => "uploading",
            Waiting::Person => "waiting for a person to write first",
            Waiting::Out => "you're not in this community any more",
            Waiting::NoRoom => {
                "this community has no room for more threads or direct messages from you"
            }
        }
    }

    /// The "not sent" reason if the item expires, after `limit_ms`, while
    /// waiting like this.
    pub fn expired(&self, limit_ms: u64) -> String {
        let days = limit_ms / 86_400_000;
        let span = match days {
            0 => "in time".to_string(),
            1 => "for a day".to_string(),
            d => format!("for {d} days"),
        };
        match self {
            Waiting::Offline => format!("Pooch couldn't reach the community {span}."),
            Waiting::CatchingUp => format!("Pooch couldn't catch up with the community {span}."),
            Waiting::Keys => {
                format!("This conversation's encryption keys weren't ready {span}.")
            }
            Waiting::KeysLost => crate::group::KEYS_LOST.into(),
            Waiting::Removal => format!(
                "A member removal didn't finish {span}, so it was never safe to send (the removed person could have read it)."
            ),
            Waiting::Earlier | Waiting::Target | Waiting::Thread => {
                "An earlier message it depends on wasn't sent.".into()
            }
            Waiting::Uploading => format!("Its files didn't finish uploading {span}."),
            Waiting::Out => "You're not in this community any more.".into(),
            Waiting::NoRoom => NO_ROOM.into(),
            Waiting::Person => {
                format!("Agents had written several times in a row, and no person wrote {span}.")
            }
        }
    }
}

/// One queued message, edit, reaction or task update.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutboxItem {
    /// Item number: authoring order on this device.
    pub id: u64,
    /// The channel, thread or DM log; for a thread that isn't sent yet,
    /// its [`stand_in`].
    pub log: LogId,
    /// What to post. If `target_item` is set, the body's target (edit,
    /// delete or reaction target, reply-to) is filled in at send time.
    pub body: Body,
    /// A queued item this one refers to.
    pub target_item: Option<u64>,
    /// When it was queued (or last retried), ms.
    pub queued_ms: u64,
    /// The `seq` reserved for the current send attempt.
    pub attempt_seq: Option<u64>,
    /// Where it stands.
    pub state: OutboxState,
}

/// Replaces the target a body refers to (for items with `target_item`).
pub fn with_target(body: &Body, target: EntryId) -> Body {
    let mut b = body.clone();
    match &mut b {
        Body::Message(m) => m.reply_to = Some(target),
        Body::Edit(e) => e.target = target,
        Body::Delete(d) => d.target = target,
        Body::React(r) => r.target = target,
        Body::ThreadOpen(t) => t.root = target,
        _ => {}
    }
    b
}

fn item_key(id: u64) -> Vec<u8> {
    let mut k = b"o/".to_vec();
    k.extend_from_slice(&id.to_be_bytes());
    k
}

/// What stands in for the log of the thread that queued item `item` opens
/// in `channel`, until it is sent (spike 12). It never leaves this device.
pub fn stand_in(channel: &LogId, item: u64) -> LogId {
    let mut m = channel.0.to_vec();
    m.extend_from_slice(&item.to_be_bytes());
    Hash(pooch_crypto::derive_key("pooch queued thread v1", &m))
}

fn encode(i: &OutboxItem) -> Vec<u8> {
    let mut e = Enc::new();
    e.array(8)
        .u64(i.id)
        .hash(&i.log)
        .u64(u64::from(i.body.kind().0))
        .bytes(&i.body.encode());
    e.opt(&i.target_item, |e, t| {
        e.u64(*t);
    });
    e.u64(i.queued_ms);
    e.opt(&i.attempt_seq, |e, s| {
        e.u64(*s);
    });
    match &i.state {
        OutboxState::Queued => {
            e.array(1).u64(0);
        }
        OutboxState::Sent(id) => {
            e.array(2).u64(1).hash(id);
        }
        OutboxState::NotSent(r) => {
            e.array(2).u64(2).str(r);
        }
    }
    e.into_bytes()
}

fn decode(b: &[u8]) -> Result<OutboxItem, WireError> {
    let mut d = Dec::new(b);
    d.array_of(8)?;
    let id = d.u64()?;
    let log = d.hash()?;
    let kind = u32::try_from(d.u64()?).map_err(|_| WireError::Shape("kind".into()))?;
    let body = Body::decode(Kind(kind), d.bytes()?)?;
    let target_item = d.opt(|d| d.u64())?;
    let queued_ms = d.u64()?;
    let attempt_seq = d.opt(|d| d.u64())?;
    let n = d.array_any()?;
    let state = match (n, d.u64()?) {
        (1, 0) => OutboxState::Queued,
        (2, 1) => OutboxState::Sent(d.hash()?),
        (2, 2) => OutboxState::NotSent(d.str()?),
        _ => return Err(WireError::Shape("outbox state".into())),
    };
    d.finish()?;
    Ok(OutboxItem {
        id,
        log,
        body,
        target_item,
        queued_ms,
        attempt_seq,
        state,
    })
}

/// The outbox of one member profile.
#[derive(Debug)]
pub struct Outbox {
    kv: KvStore,
    items: BTreeMap<u64, OutboxItem>,
    next_id: u64,
    /// Why each queued item is waiting (this session).
    pub(crate) waiting: BTreeMap<u64, Waiting>,
    /// Stand-ins of threads sent in this session, and their logs: whoever
    /// still knows a thread by its stand-in finds it (spike 12).
    opened: BTreeMap<LogId, LogId>,
}

impl Outbox {
    /// Opens (or creates) the outbox in a profile directory. If its file was
    /// damaged, everything that can still be read is kept, but nothing of it
    /// goes out by itself: what says that it was sent, changed or thrown
    /// away may be lost. Also how many those are.
    pub fn open(dir: &Path) -> Result<(Outbox, Option<usize>), CoreError> {
        let path = dir.join(FILE);
        let now = crate::entries::now_ms();
        let mut kept = 0;
        let (kv, damaged) = crate::damage::open(dir, FILE, now, |left| {
            let items = left.all.iter().filter(|(k, _)| k.starts_with(b"o/"));
            let mut ops = Vec::new();
            // The number of a lost one never stands for a new one.
            let mut next = now;
            for mut i in items.filter_map(|(_, v)| decode(v).ok()) {
                next = next.max(i.id + 1);
                if i.state == OutboxState::Queued {
                    i.state = OutboxState::NotSent(MAYBE_SENT.into());
                }
                kept += usize::from(matches!(i.state, OutboxState::NotSent(_)));
                ops.push(KvOp::Put(item_key(i.id), encode(&i).into()));
            }
            ops.push(KvOp::Put(b"n".to_vec(), next.to_be_bytes()[..].into()));
            Ok(ops)
        })?;
        let mut items = BTreeMap::new();
        for (_, v) in kv.scan(b"o/") {
            let item = decode(v).map_err(|e| CoreError::corrupt(&path, &e.to_string()))?;
            items.insert(item.id, item);
        }
        let stored_next = kv
            .get(b"n")
            .and_then(|b| <[u8; 8]>::try_from(b).ok())
            .map(u64::from_be_bytes)
            .unwrap_or(1);
        let next_id = stored_next.max(items.keys().next_back().map_or(1, |m| m + 1));
        let outbox = Outbox {
            kv,
            items,
            next_id,
            waiting: BTreeMap::new(),
            opened: BTreeMap::new(),
        };
        Ok((outbox, damaged.then_some(kept)))
    }

    /// The thread that isn't sent yet and that `log` stands in for: the
    /// item that opens it (spike 12).
    pub fn unsent_thread(&self, log: &LogId) -> Option<&OutboxItem> {
        self.items.values().find(|i| {
            matches!(i.body, Body::ThreadOpen(_))
                && !matches!(i.state, OutboxState::Sent(_))
                && stand_in(&i.log, i.id) == *log
        })
    }

    /// The log behind a stand-in whose thread was sent meanwhile; any other
    /// log as it is.
    pub fn current(&self, log: &LogId) -> LogId {
        self.opened.get(log).copied().unwrap_or(*log)
    }

    /// The stand-in a thread had before it was sent, if that was in this
    /// session.
    pub fn stood_in(&self, thread: &LogId) -> Option<LogId> {
        let of = self.opened.iter().find(|(_, real)| *real == thread);
        of.map(|(s, _)| *s)
    }

    /// Notes durably that an item was sent as `entry`. If it opened a
    /// thread, what is queued under its stand-in moves to the thread's log
    /// in the same transaction. Returns the items that moved.
    pub(crate) fn sent(&mut self, item: u64, entry: EntryId) -> Result<Vec<u64>, CoreError> {
        let Some(mut it) = self.items.get(&item).cloned() else {
            return Ok(Vec::new());
        };
        it.state = OutboxState::Sent(entry);
        let mut changed = vec![it];
        let mut was = None;
        if matches!(changed[0].body, Body::ThreadOpen(_)) {
            let of = stand_in(&changed[0].log, item);
            let inside = self.items.values().filter(|i| i.log == of).cloned();
            changed.extend(inside.map(|i| OutboxItem { log: entry, ..i }));
            was = Some(of);
        }
        let puts = changed
            .iter()
            .map(|i| KvOp::Put(item_key(i.id), encode(i).into()));
        self.kv.commit(puts.collect())?;
        if let Some(of) = was {
            self.opened.insert(of, entry);
        }
        self.waiting.remove(&item);
        let moved = changed[1..].iter().map(|i| i.id).collect();
        self.items.extend(changed.into_iter().map(|i| (i.id, i)));
        Ok(moved)
    }

    /// Every item, in authoring order.
    pub fn items(&self) -> impl Iterator<Item = &OutboxItem> {
        self.items.values()
    }

    /// One item.
    pub fn get(&self, id: u64) -> Option<&OutboxItem> {
        self.items.get(&id)
    }

    /// True if nothing is waiting.
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Why a queued item is waiting, if known.
    pub fn waiting(&self, id: u64) -> Option<&Waiting> {
        self.waiting.get(&id)
    }

    /// Saves a new item durably and returns its number.
    pub(crate) fn push(
        &mut self,
        log: LogId,
        body: Body,
        target_item: Option<u64>,
        now: u64,
    ) -> Result<u64, CoreError> {
        let id = self.next_id;
        let item = OutboxItem {
            id,
            log,
            body,
            target_item,
            queued_ms: now,
            attempt_seq: None,
            state: OutboxState::Queued,
        };
        self.kv.commit(vec![
            KvOp::Put(b"n".to_vec(), (id + 1).to_be_bytes()[..].into()),
            KvOp::Put(item_key(id), encode(&item).into()),
        ])?;
        self.next_id = id + 1;
        self.items.insert(id, item);
        Ok(id)
    }

    /// Saves a changed item durably.
    pub(crate) fn put(&mut self, item: OutboxItem) -> Result<(), CoreError> {
        self.kv
            .commit(vec![KvOp::Put(item_key(item.id), encode(&item).into())])?;
        if item.state != OutboxState::Queued {
            self.waiting.remove(&item.id);
        }
        self.items.insert(item.id, item);
        Ok(())
    }

    /// Removes an item durably.
    pub(crate) fn remove(&mut self, id: u64) -> Result<Option<OutboxItem>, CoreError> {
        if !self.items.contains_key(&id) {
            return Ok(None);
        }
        self.kv.commit(vec![KvOp::Delete(item_key(id))])?;
        self.waiting.remove(&id);
        Ok(self.items.remove(&id))
    }

    /// The first queued item of each log, in authoring order of those
    /// heads, passing over the items in `aside` (their files are still
    /// being uploaded) and those in a thread that isn't sent yet.
    pub(crate) fn heads(&self, aside: &BTreeSet<u64>) -> Vec<u64> {
        let mut seen: Vec<LogId> = Vec::new();
        let mut out = Vec::new();
        for i in self.items.values() {
            if i.state == OutboxState::Queued
                && !aside.contains(&i.id)
                && !seen.contains(&i.log)
                && self.unsent_thread(&i.log).is_none()
            {
                seen.push(i.log);
                out.push(i.id);
            }
        }
        out
    }
}

/// A placeholder target for a body whose target is a queued item.
pub(crate) const PLACEHOLDER: Hash = Hash::ZERO;
