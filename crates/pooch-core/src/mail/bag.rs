//! The app's side of the mailbox: what you wrote and got, kept on this
//! device in `private.kv`, and the way out and in.
//!
//! None of it is in the entry store that syncs. So nothing here can end up
//! in a list of heads, a statement or an answer to a request: there is no
//! rule to forget.
//!
//! ```text
//! private.kv (owner-only)
//! l/<letter>        [arrived_ms, deleted, bytes]: a letter, yours or
//!                   theirs, as it was signed. Of a deleted one everything
//!                   but what it said stays: the ID, so that it can't come
//!                   back when somebody hands it over once more, and its
//!                   place
//! w/<letter>        [arrived_ms, [head…], root / null, bytes]: one that
//!                   doesn't count, or not yet
//! x/<envelope>      [arrived_ms, bytes / null]: one that couldn't be
//!                   opened, or that needs a newer Pooch
//! t/<conversation>  [start, [person…]]: one that you started
//! q/<item:u64be>    [conversation, start / null, [person…], kind,
//!                    about / null, what it says, queued_ms, reason / null]:
//!                   not signed yet
//! p/<letter>        [sent, written_ms, reason / null,
//!                    [[device, whose, [run, receipt, envelope] / null]…]]:
//!                   which devices one of yours is handed over for
//! n/<conversation>  the last number used in it
//! c                 the last run of the server that knew every receipt
//! i                 next item (u64 BE)
//! m                 [letters that this device will never get, the server's
//!                    last count of them, how many it said]
//! u                 how many couldn't be opened
//! ```
//!
//! **Out.** A message waits until this device is connected and knows
//! everything the server announced, exactly like one in the
//! [`crate::outbox`]. Then it is numbered, signed and written down in one
//! transaction, with the devices it is for, and sealed to each. It is
//! "sent" once the server has it for everybody. (If one of somebody's
//! mailboxes is full, their others count, and that one is tried again.)
//!
//! **In.** What comes is opened and written down, and only then does the
//! server hear that it can delete it. It counts if the signature is right,
//! this device's person is one of those named in it, and its author and
//! their device were in the community when it was written
//! ([`pooch_log::letter`]). What doesn't count is kept for as long as
//! something can wait: entries that come later can change that.
//!
//! **Nothing is lost without a word.** [`PrivateView::missing`],
//! [`MemberCore::private_missed`] and [`MemberCore::private_unreadable`]
//! say how much, as far as this device can know.
//!
//! **Who may do what** is as in a channel: only its author changes a
//! message or takes it back, the last change counts, and a deletion can't be
//! undone. Everybody in the conversation can react and answer. Unlike in a
//! channel nobody can delete what others wrote.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap};
use std::path::Path;

use pooch_crypto::{PublicKey, hash_blake3, random_bytes};
use pooch_group::Leaf;
use pooch_group::chain::KeyLog;
use pooch_log::{Letter as Claim, Standing};
use pooch_store::{KvOp, KvStore};
use pooch_wire::codec::{Dec, Enc};
use pooch_wire::{EntryId, Hash, IdentityId, WireError};

use super::letter::{
    Content, Letter, LetterId, MAX_EMOJI, MAX_HEADS, MAX_PARENTS, MAX_PEOPLE, MAX_TEXT, Signed,
    Start, Unread, conversation, devices_hash, envelope_info, join, pad, split, unpad,
};
use super::{EnvelopeId, KEEP_DAYS, MAX_IDS, MailMsg, NotTaken, Receipt, Run, sized};
use crate::Out;
use crate::error::CoreError;
use crate::group::Kill;
use crate::member::{AuthState, CoreEvent, MemberCore};
use crate::outbox::Waiting;

/// File name in a member profile.
pub const FILE: &str = "private.kv";

/// Envelopes handed over and not confirmed, at most.
const FLYING: usize = 64;
/// Ticks after which one is handed over again.
const AGAIN: u64 = 100;
/// Ticks until the next try after a full mailbox (a minute).
const FULL_FOR: u64 = 1200;
/// Ticks until the next try after any other no.
const NO_FOR: u64 = 200;
const DAY_MS: u64 = 86_400_000;
/// For so long something can still come that has to do with an old letter.
const LONG_MS: u64 = (KEEP_DAYS as u64 + 1) * DAY_MS;
/// Letters that don't count and are kept all the same, at most.
const MAX_HELD: usize = 2000;
/// More than this is just "many".
const MANY: u64 = 1000;

/// Where one of your messages stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PrivateState {
    /// On its way, or waiting, and for what.
    Sending(&'static str),
    /// The server has it for the others.
    Sent,
    /// Gave up, and why.
    NotSent(String),
}

/// What there is to see of a letter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Shown {
    /// Its text.
    Text(String),
    /// It was taken back, or deleted here.
    Deleted,
    /// It was written with a newer version of Pooch, and this one can't show
    /// it. It stays, and a newer version will.
    NeedsNewer,
}

/// A message in a conversation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrivateMessage {
    /// Its ID.
    pub id: LetterId,
    /// Who wrote it.
    pub author: IdentityId,
    /// The author's clock (ms).
    pub ts: u64,
    /// When it came to this device, by its clock (ms). For one of your own:
    /// when it was signed.
    pub arrived: u64,
    /// What it says.
    pub shown: Shown,
    /// Its author changed it.
    pub edited: bool,
    /// Which message it answers.
    pub reply_to: Option<LetterId>,
    /// Who reacts to it, by emoji.
    pub reactions: BTreeMap<String, BTreeSet<IdentityId>>,
    /// Its author had seen a letter that isn't here.
    pub after_missing: bool,
    /// Its device signed two different letters with one number: it told
    /// different people, or devices, different things.
    pub twice: bool,
    /// `None` for one that this device didn't write.
    pub state: Option<PrivateState>,
}

/// One of yours that isn't signed yet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unsent {
    /// Its number.
    pub item: u64,
    /// What it says.
    pub content: Content,
    /// Where it stands.
    pub state: PrivateState,
}

/// A conversation.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PrivateView {
    /// Everybody in it, you too.
    pub people: Vec<IdentityId>,
    /// In order: every message after those its author had seen.
    pub messages: Vec<PrivateMessage>,
    /// Not signed yet, oldest first.
    pub unsent: Vec<Unsent>,
    /// At least so many letters exist that never came here, because others
    /// follow them. 1000 stands for "many".
    pub missing: u64,
}

/// A conversation in the list of all.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrivateTalk {
    /// Its ID.
    pub id: Hash,
    /// Everybody in it, you too.
    pub people: Vec<IdentityId>,
}

/// What came and can't be shown in any conversation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Unreadable {
    /// So many couldn't be opened, or made no sense.
    pub unopened: u64,
    /// So many need a newer Pooch. They are kept for it.
    pub newer: u64,
    /// So many were written, as far as one can tell, by somebody who
    /// wasn't in the community any more, or with a device that had been
    /// removed.
    pub refused: u64,
    /// For so many that can't be told yet.
    pub waiting: u64,
}

/// A letter that is kept.
#[derive(Clone, Debug)]
struct Kept {
    signed: Signed,
    arrived: u64,
    /// It was taken back, or deleted here: what it said doesn't come back.
    /// (One that only came bare is filled in if the rest comes.)
    deleted: bool,
}

impl Kept {
    fn letter(&self) -> &Letter {
        self.signed.letter()
    }

    fn shown(&self) -> Shown {
        match &self.letter().content {
            _ if self.deleted || self.signed.is_bare() => Shown::Deleted,
            Content::Message { text, .. } => Shown::Text(text.clone()),
            _ => Shown::NeedsNewer,
        }
    }

    /// Lets go of what it said. True if there was something.
    fn strip(&mut self) -> bool {
        let c = &self.letter().content;
        if matches!(c, Content::Delete { .. } | Content::React { .. }) {
            return false;
        }
        self.deleted = true;
        self.signed.strip()
    }

    fn encode(&self) -> Vec<u8> {
        let mut e = Enc::new();
        let bytes = self.signed.bytes();
        e.array(3)
            .u64(self.arrived)
            .bool(self.deleted)
            .bytes(&bytes);
        e.into_bytes()
    }

    fn decode(b: &[u8]) -> Result<Kept, WireError> {
        let mut d = Dec::new(b);
        d.array_of(3)?;
        Ok(Kept {
            arrived: d.u64()?,
            deleted: d.bool()?,
            signed: restored(d.bytes()?)?,
        })
    }
}

fn restored(bytes: &[u8]) -> Result<Signed, WireError> {
    Signed::restore(bytes).map_err(|_| WireError::Shape("not a letter".into()))
}

/// A letter that doesn't count, or not yet.
#[derive(Clone, Debug)]
struct Held {
    letter: Signed,
    arrived: u64,
    /// The heads of the membership log here when it came.
    had: Vec<EntryId>,
    /// Where its way leads to.
    root: Option<Hash>,
    refused: bool,
}

impl Held {
    fn encode(&self) -> Vec<u8> {
        let mut e = Enc::new();
        e.array(4)
            .u64(self.arrived)
            .list(&self.had, |e, h| {
                e.hash(h);
            })
            .opt(&self.root, |e, r| {
                e.hash(r);
            })
            .bytes(&self.letter.bytes());
        e.into_bytes()
    }

    fn decode(b: &[u8]) -> Result<Held, WireError> {
        let mut d = Dec::new(b);
        d.array_of(4)?;
        Ok(Held {
            arrived: d.u64()?,
            had: d.list(|d| d.hash())?,
            root: d.opt(|d| d.hash())?,
            letter: restored(d.bytes()?)?,
            refused: false,
        })
    }
}

/// A conversation, as far as it is known here.
#[derive(Clone, Debug, Default)]
struct Talk {
    start: Option<Start>,
    people: Vec<IdentityId>,
    letters: BTreeSet<LetterId>,
    /// Letters that nothing here follows.
    ends: BTreeSet<LetterId>,
    /// What was taken back, and by whom. Counts only from the author.
    gone: BTreeMap<LetterId, BTreeSet<IdentityId>>,
}

#[derive(Clone, Debug)]
struct Item {
    talk: Hash,
    start: Option<Start>,
    people: Vec<IdentityId>,
    content: Content,
    queued_ms: u64,
    failed: Option<String>,
}

/// A device that a letter is for.
#[derive(Clone, Debug)]
struct Stop {
    device: PublicKey,
    /// If it is one of my own, the server doesn't write it down, so this app
    /// remembers it until it was fetched.
    whose: IdentityId,
    taken: Option<Taken>,
}

/// The server has it.
#[derive(Clone, Copy, Debug)]
struct Taken {
    run: Run,
    receipt: Receipt,
    envelope: EnvelopeId,
}

#[derive(Clone, Debug)]
struct Post {
    sent: bool,
    written_ms: u64,
    failed: Option<String>,
    stops: Vec<Stop>,
}

/// Which copy of which letter.
type For = (LetterId, PublicKey);

/// What the server brought: where its way leads to, and the envelope.
type Came = BTreeMap<EnvelopeId, (Option<Hash>, Vec<u8>)>;

/// The private messages of a member profile.
pub struct Private {
    kv: KvStore,
    me: IdentityId,
    letters: BTreeMap<LetterId, Kept>,
    talks: BTreeMap<Hash, Talk>,
    /// Every letter that another one follows.
    followed: BTreeSet<LetterId>,
    held: BTreeMap<LetterId, Held>,
    /// What the community looked like when they were last judged.
    judged: Option<(usize, Vec<Hash>)>,
    unopened: u64,
    newer: u64,
    items: BTreeMap<u64, Item>,
    next_item: u64,
    posts: BTreeMap<LetterId, Post>,
    missed: u64,
    /// The last count of them, and how many of it are in `missed`.
    tally: (Hash, u64),
    /// What the server has to get yet.
    todo: BTreeSet<For>,
    /// Which copy for a device of mine an envelope that the server has is.
    copies: BTreeMap<EnvelopeId, For>,
    /// Letters for devices that are all gone.
    astray: BTreeSet<LetterId>,
    /// The last run of the server that knew every receipt.
    checked: Option<Run>,
    // This connection:
    /// Set once the server has said that it has a mailbox.
    run: Option<Run>,
    /// When it asked for what waits, until the server answers.
    asked: Option<u64>,
    /// Receipts that the server has to look at, and when they were sent.
    unchecked: BTreeMap<Receipt, For>,
    check_at: Option<u64>,
    flying: BTreeMap<EnvelopeId, (LetterId, PublicKey, u64)>,
    not_before: BTreeMap<For, u64>,
    /// Devices whose mailbox is full, and when to try again.
    full: BTreeMap<PublicKey, u64>,
    heard: Vec<MailMsg>,
    /// Envelopes that wait until this device knows what the server knows.
    came: Came,
}

/// Says how much there is, never who or what.
impl std::fmt::Debug for Private {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Private").finish_non_exhaustive()
    }
}

fn key(kind: &[u8], id: &[u8]) -> Vec<u8> {
    [kind, id].concat()
}

fn number(b: Option<&[u8]>) -> u64 {
    b.and_then(|b| <[u8; 8]>::try_from(b).ok())
        .map_or(0, u64::from_be_bytes)
}

fn write_people(e: &mut Enc, all: &[IdentityId]) {
    e.list(all, |e, p| {
        e.hash(p);
    });
}

impl Item {
    fn encode(&self) -> Vec<u8> {
        let mut e = Enc::new();
        e.array(8).hash(&self.talk).opt(&self.start, |e, s| {
            e.bytes(s);
        });
        write_people(&mut e, &self.people);
        let c = &self.content;
        e.u64(c.kind()).opt(&c.target().copied(), |e, t| {
            e.hash(t);
        });
        e.bytes(&c.encode()).u64(self.queued_ms);
        e.opt(&self.failed, |e, r| {
            e.str(r);
        });
        e.into_bytes()
    }

    fn decode(b: &[u8]) -> Result<Item, WireError> {
        let mut d = Dec::new(b);
        d.array_of(8)?;
        Ok(Item {
            talk: d.hash()?,
            start: d.opt(sized)?,
            people: d.list(|d| d.hash())?,
            content: {
                let (kind, about) = (d.u64()?, d.opt(|d| d.hash())?);
                Content::decode(kind, about, d.bytes()?)
            },
            queued_ms: d.u64()?,
            failed: d.opt(|d| d.str())?,
        })
    }
}

impl Post {
    fn encode(&self) -> Vec<u8> {
        let mut e = Enc::new();
        e.array(4).bool(self.sent).u64(self.written_ms);
        e.opt(&self.failed, |e, r| {
            e.str(r);
        });
        e.list(&self.stops, |e, s| {
            e.array(3).key(&s.device).hash(&s.whose);
            e.opt(&s.taken, |e, t| {
                e.array(3).bytes(&t.run).bytes(&t.receipt).hash(&t.envelope);
            });
        });
        e.into_bytes()
    }

    fn decode(b: &[u8]) -> Result<Post, WireError> {
        let mut d = Dec::new(b);
        d.array_of(4)?;
        Ok(Post {
            sent: d.bool()?,
            written_ms: d.u64()?,
            failed: d.opt(|d| d.str())?,
            stops: d.list(|d| {
                d.array_of(3)?;
                Ok(Stop {
                    device: d.key()?,
                    whose: d.hash()?,
                    taken: d.opt(|d| {
                        d.array_of(3)?;
                        Ok(Taken {
                            run: sized(d)?,
                            receipt: sized(d)?,
                            envelope: d.hash()?,
                        })
                    })?,
                })
            })?,
        })
    }

    fn only_mine(&self, me: &IdentityId) -> bool {
        self.stops.iter().all(|s| s.whose == *me)
    }
}

impl Private {
    /// Opens (or creates) them in a profile folder. A record that makes no
    /// sense is left alone and counted, and the others are there.
    pub(crate) fn open(dir: &Path, me: IdentityId) -> Result<Private, CoreError> {
        let (kv, _repair) = KvStore::open(&dir.join(FILE))?;
        let mut p = Private {
            me,
            letters: BTreeMap::new(),
            talks: BTreeMap::new(),
            followed: BTreeSet::new(),
            held: BTreeMap::new(),
            judged: None,
            unopened: number(kv.get(b"u")),
            newer: 0,
            items: BTreeMap::new(),
            next_item: number(kv.get(b"i")).max(1),
            posts: BTreeMap::new(),
            missed: 0,
            tally: (Hash::ZERO, 0),
            todo: BTreeSet::new(),
            copies: BTreeMap::new(),
            astray: BTreeSet::new(),
            checked: kv.get(b"c").and_then(|b| Run::try_from(b).ok()),
            run: None,
            asked: None,
            unchecked: BTreeMap::new(),
            check_at: None,
            flying: BTreeMap::new(),
            not_before: BTreeMap::new(),
            full: BTreeMap::new(),
            heard: Vec::new(),
            came: Came::new(),
            kv,
        };
        if let Some(b) = p.kv.get(b"m") {
            let mut d = Dec::new(b);
            let mut read = || {
                d.array_of(3)?;
                Ok::<_, WireError>((d.u64()?, (d.hash()?, d.u64()?)))
            };
            (p.missed, p.tally) = read().unwrap_or_default();
        }
        let id = |k: &[u8]| Hash::from_slice(&k[2..]).unwrap_or(Hash::ZERO);
        let mut damaged = 0;
        for (k, v) in p.kv.scan(b"t/") {
            let mut d = Dec::new(v);
            let mut read = || {
                d.array_of(2)?;
                Ok::<_, WireError>((d.opt(sized)?, d.list(|d| d.hash())?))
            };
            if let Ok((start, people)) = read() {
                let t = p.talks.entry(id(k)).or_default();
                (t.start, t.people) = (start, people);
            }
        }
        let mut letters = Vec::new();
        for (k, v) in p.kv.scan(b"l/") {
            match Kept::decode(v) {
                Ok(kept) => letters.push((id(k), kept)),
                Err(_) => damaged += 1,
            }
        }
        for (k, v) in p.kv.scan(b"w/") {
            match Held::decode(v) {
                Ok(h) => {
                    p.held.insert(id(k), h);
                }
                Err(_) => damaged += 1,
            }
        }
        for (_, v) in p.kv.scan(b"x/") {
            let mut d = Dec::new(v);
            let kept = d.array_of(2).and_then(|()| d.u64());
            let newer = kept.and_then(|_| d.opt(|d| d.bytes().map(drop)));
            p.newer += u64::from(newer.is_ok_and(|n| n.is_some()));
        }
        for (k, v) in p.kv.scan(b"q/") {
            match Item::decode(v) {
                Ok(item) => {
                    p.items.insert(number(Some(&k[2..])), item);
                }
                Err(_) => damaged += 1,
            }
        }
        let posts = p.kv.scan(b"p/");
        let posts = posts.filter_map(|(k, v)| Some((id(k), Post::decode(v).ok()?)));
        let posts: Vec<(LetterId, Post)> = posts.collect();
        p.unopened += damaged;
        for (id, l) in letters {
            p.know(id, l);
        }
        for (id, post) in posts {
            p.look_astray(&id, &post);
            p.put_post(id, post);
        }
        Ok(p)
    }

    fn know(&mut self, id: LetterId, k: Kept) {
        let l = k.letter();
        let talk = self.talks.entry(l.talk).or_default();
        for parent in &l.parents {
            talk.ends.remove(parent);
            self.followed.insert(*parent);
        }
        if !self.followed.contains(&id) {
            talk.ends.insert(id);
        }
        if let Content::Delete { target } = &l.content {
            let by = talk.gone.entry(*target).or_default();
            by.insert(l.author);
        }
        (talk.start, talk.people) = (l.start, l.people.clone());
        talk.letters.insert(id);
        self.letters.insert(id, k);
    }

    /// Whether the author of `l` took it back, or took back what it changes,
    /// or that was deleted here.
    fn is_gone(&self, id: &LetterId, l: &Letter) -> bool {
        let of = match &l.content {
            Content::Edit { target, .. } => target,
            Content::Message { .. } | Content::Unknown { .. } => id,
            _ => return false,
        };
        let talk = self.talks.get(&l.talk);
        let by = talk.and_then(|t| t.gone.get(of));
        by.is_some_and(|by| by.contains(&l.author))
            || self.letters.get(of).is_some_and(|k| k.deleted)
    }

    /// Keeps a letter from now on: what to write down for it. True if
    /// something that may be on the disk was taken back.
    fn keep(&mut self, signed: Signed, arrived: u64, ops: &mut Vec<KvOp>) -> bool {
        let id = signed.id();
        let gone = self.is_gone(&id, signed.letter());
        let mut k = Kept {
            signed,
            arrived,
            deleted: false,
        };
        let any = gone && k.strip();
        ops.push(KvOp::Put(key(b"l/", &id.0), k.encode()));
        let content = k.letter().content.clone();
        self.know(id, k);
        match content {
            Content::Delete { target } => self.strip(&target, ops) || any,
            _ => any,
        }
    }

    /// Lets go of what a letter said, and of every change to it, if its
    /// author took it back or it was deleted here. What isn't with everybody
    /// yet goes there bare.
    fn strip(&mut self, target: &LetterId, ops: &mut Vec<KvOp>) -> bool {
        let talk = self.letters.get(target).map(|k| k.letter().talk);
        let all = talk.and_then(|t| self.talks.get(&t));
        let all = all.into_iter().flat_map(|t| &t.letters);
        let gone = all.filter(|id| {
            let l = self.letters.get(id).map(Kept::letter);
            l.is_some_and(|l| {
                let edits = matches!(&l.content, Content::Edit { target: t, .. } if t == target);
                (*id == target || edits) && self.is_gone(id, l)
            })
        });
        let mut any = false;
        for id in gone.copied().collect::<Vec<LetterId>>() {
            if let Some(k) = self.letters.get_mut(&id) {
                any |= k.strip();
                ops.push(KvOp::Put(key(b"l/", &id.0), k.encode()));
            }
        }
        any
    }

    /// Writes it down. If something was taken back, nothing of it stays in
    /// the file.
    fn commit(&mut self, ops: Vec<KvOp>, compact: bool) -> Result<(), CoreError> {
        if compact {
            self.kv.commit_and_compact(ops)?;
        } else {
            self.kv.commit(ops)?;
        }
        Ok(())
    }

    /// A letter as it was signed (tests).
    #[cfg(test)]
    pub(crate) fn letter(&self, id: &LetterId) -> &Letter {
        self.letters[id].letter()
    }

    /// The same with its signature (tests).
    #[cfg(test)]
    pub(crate) fn signed(&self, id: &LetterId) -> &Signed {
        &self.letters[id].signed
    }

    /// Puts nonsense under `key` (tests).
    #[cfg(test)]
    pub(crate) fn spoil(&mut self, key: &[u8]) {
        let junk = KvOp::Put(key.to_vec(), vec![1, 2, 3]);
        assert!(self.kv.commit(vec![junk]).is_ok());
    }

    /// Where everything stands (tests).
    #[cfg(test)]
    pub(crate) fn describe(&self) -> String {
        let posts = self.posts.values();
        let open = posts.filter(|p| !p.sent || p.stops.iter().any(|s| s.taken.is_none()));
        format!(
            "run {:?} items {} todo {} flying {} copies {} astray {} held {} open {:?}",
            self.run,
            self.items.len(),
            self.todo.len(),
            self.flying.len(),
            self.copies.len(),
            self.astray.len(),
            self.held.len(),
            open.collect::<Vec<_>>()
        )
    }

    fn nothing_to_do(&self) -> bool {
        self.items.values().all(|i| i.failed.is_some())
            && self.heard.is_empty()
            && self.came.is_empty()
            && self.held.is_empty()
            && self.unchecked.is_empty()
            && self.todo.is_empty()
            && self.astray.is_empty()
    }

    /// The connection is new, or gone.
    pub(crate) fn disconnected(&mut self) {
        self.run = None;
        self.asked = None;
        self.unchecked.clear();
        self.check_at = None;
        self.flying.clear();
        self.not_before.clear();
        self.full.clear();
        self.heard.clear();
        self.came.clear();
    }

    /// Something from the server.
    pub(crate) fn hear(&mut self, m: MailMsg) {
        self.heard.push(m);
    }

    fn put_post(&mut self, id: LetterId, post: Post) -> KvOp {
        let op = KvOp::Put(key(b"p/", &id.0), post.encode());
        self.forget_post(&id);
        for s in &post.stops {
            match s.taken {
                None if post.failed.is_none() => {
                    self.todo.insert((id, s.device));
                }
                Some(t) if s.whose == self.me => {
                    self.copies.insert(t.envelope, (id, s.device));
                }
                _ => {}
            }
        }
        self.posts.insert(id, post);
        op
    }

    fn forget_post(&mut self, id: &LetterId) {
        for s in self.posts.remove(id).into_iter().flat_map(|p| p.stops) {
            self.todo.remove(&(*id, s.device));
            if let Some(t) = s.taken {
                self.copies.remove(&t.envelope);
            }
        }
    }

    fn look_astray(&mut self, id: &LetterId, post: &Post) {
        if post.only_mine(&self.me) && !post.sent && post.failed.is_none() {
            self.astray.insert(*id);
        }
    }

    /// Every letter after its parents, and otherwise by the clock.
    fn in_order(&self, talk: &Hash) -> Vec<(LetterId, &Kept)> {
        let Some(all) = self.talks.get(talk).map(|t| &t.letters) else {
            return Vec::new();
        };
        let mut waits: BTreeMap<LetterId, usize> = BTreeMap::new();
        let mut after: BTreeMap<LetterId, Vec<LetterId>> = BTreeMap::new();
        let mut ready = BinaryHeap::new();
        let ts = |id: &LetterId| self.letters.get(id).map_or(0, |k| k.letter().ts);
        for id in all {
            let parents = self.letters.get(id).into_iter();
            let parents = parents.flat_map(|k| &k.letter().parents);
            let here: Vec<&LetterId> = parents.filter(|p| all.contains(p)).collect();
            for p in &here {
                after.entry(**p).or_default().push(*id);
            }
            if here.is_empty() {
                ready.push(Reverse((ts(id), *id)));
            }
            waits.insert(*id, here.len());
        }
        let mut out = Vec::new();
        while let Some(Reverse((_, id))) = ready.pop() {
            out.extend(self.letters.get(&id).map(|k| (id, k)));
            for next in after.remove(&id).unwrap_or_default() {
                if let Some(n) = waits.get_mut(&next) {
                    *n -= 1;
                    if *n == 0 {
                        ready.push(Reverse((ts(&next), next)));
                    }
                }
            }
        }
        out
    }

    /// What a new letter names as seen: this device's own last one, so that
    /// its letters stay in their order whatever others do, and then the
    /// newest that nothing follows.
    fn parents(&self, talk: &Hash, device: &PublicKey) -> Vec<LetterId> {
        let Some(t) = self.talks.get(talk) else {
            return Vec::new();
        };
        let mine = t.letters.iter().filter_map(|id| {
            let l = self.letters.get(id)?.letter();
            (l.device == *device).then_some((l.n, *id))
        });
        let last = mine.max().map(|(_, id)| id);
        let mut ends: Vec<LetterId> = t.ends.iter().copied().collect();
        ends.sort_by_key(|id| Reverse(self.letters.get(id).map(|k| k.arrived)));
        let mut out: Vec<LetterId> = last.into_iter().collect();
        out.extend(ends.into_iter().filter(|id| Some(*id) != last));
        out.truncate(MAX_PARENTS);
        out
    }

    /// Letters that others here follow and that aren't here. Not those from
    /// before this device was there: what the first ones to arrive follow,
    /// and the first of each device that had written before.
    fn absent(&self, t: &Talk) -> BTreeSet<LetterId> {
        let all = || t.letters.iter().filter_map(|id| self.letters.get(id));
        let start = all().map(|k| k.arrived).min();
        let mut first: BTreeMap<PublicKey, u64> = BTreeMap::new();
        for l in all().map(Kept::letter) {
            let n = first.entry(l.device).or_insert(l.n);
            *n = l.n.min(*n);
        }
        let mut out = BTreeSet::new();
        let mut older = BTreeSet::new();
        for k in all() {
            let l = k.letter();
            let is_first = l.n > 1 && first.get(&l.device) == Some(&l.n);
            let old = is_first || Some(k.arrived) == start;
            let to = if old { &mut older } else { &mut out };
            to.extend(l.parents.iter().copied());
        }
        out.retain(|id| !t.letters.contains(id) && !older.contains(id));
        out
    }

    /// What to hand over next: for others first, and in the order of
    /// writing. To a full mailbox only one, from time to time.
    fn next(&self, tick: u64) -> Vec<For> {
        let on_the_way: BTreeSet<For> = self.flying.values().map(|(l, d, _)| (*l, *d)).collect();
        let due = self.todo.iter().filter(|to| {
            !on_the_way.contains(to) && self.not_before.get(to).is_none_or(|t| tick >= *t)
        });
        let own = |(id, device): &For| {
            let post = self.posts.get(id);
            let mut stops = post.into_iter().flat_map(|p| &p.stops);
            stops.any(|s| s.device == *device && s.whose == self.me)
        };
        let written = |id: &LetterId| {
            let l = self.letters.get(id).map(Kept::letter);
            l.map(|l| (l.ts, l.n))
        };
        let mut next: Vec<For> = due.copied().collect();
        next.sort_by_cached_key(|to| (own(to), written(&to.0)));
        let mut tried: BTreeSet<PublicKey> = on_the_way.iter().map(|(_, d)| *d).collect();
        next.retain(|(_, d)| match self.full.get(d) {
            Some(t) => tick >= *t && tried.insert(*d),
            None => true,
        });
        next.truncate(FLYING.saturating_sub(self.flying.len()));
        next
    }

    /// Whether the server has it for everybody: for each of their devices,
    /// but those whose mailbox is full if there are others.
    fn is_sent(&self, post: &Post) -> bool {
        let mut each: BTreeMap<IdentityId, (bool, bool)> = BTreeMap::new();
        for s in post.stops.iter().filter(|s| s.whose != self.me) {
            let (any, all) = each.entry(s.whose).or_insert((false, true));
            *any |= s.taken.is_some();
            *all &= s.taken.is_some() || self.full.contains_key(&s.device);
        }
        !each.is_empty() && each.values().all(|(any, all)| *any && *all)
    }

    /// Something that can't be shown came. Each counts once.
    fn cant_read(&mut self, id: &EnvelopeId, newer: Option<&[u8]>, now: u64) -> Vec<KvOp> {
        let k = key(b"x/", &id.0);
        if self.kv.get(&k).is_some() {
            return Vec::new();
        }
        let mut e = Enc::new();
        e.array(2).u64(now).opt(&newer, |e, b| {
            e.bytes(b);
        });
        let mut ops = vec![KvOp::Put(k, e.into_bytes())];
        if newer.is_some() {
            self.newer += 1;
        } else {
            ops.push(self.one_more_unopened());
        }
        ops
    }

    fn one_more_unopened(&mut self) -> KvOp {
        self.unopened += 1;
        KvOp::Put(b"u".to_vec(), self.unopened.to_be_bytes().to_vec())
    }
}

impl MemberCore {
    /// Whether private messages work with `who` at all: they are for people.
    fn is_person(&self, who: &IdentityId) -> bool {
        let view = self.store().membership();
        let state = self.state();
        state.is_member(who)
            && !state.servers.contains(who)
            && view.identities().agent_of(view.graph(), who).is_none()
    }

    /// Whether this device may write to these.
    fn check_private(&self, others: &[IdentityId]) -> Result<(), CoreError> {
        self.check_in()?;
        let me = self.identity();
        let people = self.is_person(&me) && others.iter().all(|p| self.is_person(p));
        if others.contains(&me) || !people {
            return Err(CoreError::NotAllowed(
                "This works only between people in the community.".into(),
            ));
        }
        Ok(())
    }

    /// The conversation with one other person. There is exactly one.
    pub fn private_with(&self, other: &IdentityId) -> Hash {
        let both = [*other, self.identity()];
        conversation(&self.store().community(), &both, None)
    }

    /// Starts a conversation with two others or more. The same people can
    /// have several. Nobody hears of it before something is written.
    pub fn private_start(&mut self, others: &[IdentityId]) -> Result<Hash, CoreError> {
        self.check_private(others)?;
        let me = self.identity();
        let all: BTreeSet<IdentityId> = others.iter().copied().chain([me]).collect();
        if !(3..=MAX_PEOPLE).contains(&all.len()) {
            return Err(CoreError::Cannot(
                format!("A group can have 3 to {MAX_PEOPLE} people."),
                "Use a channel for more.",
            ));
        }
        let start: Start = random_bytes().map_err(|_| CoreError::NoRandomness)?;
        let all: Vec<IdentityId> = all.into_iter().collect();
        let talk = conversation(&self.store().community(), &all, Some(&start));
        let mut e = Enc::new();
        e.array(2).bytes(&start);
        write_people(&mut e, &all);
        let p = &mut self.private;
        p.kv.commit(vec![KvOp::Put(key(b"t/", &talk.0), e.into_bytes())])?;
        let t = p.talks.entry(talk).or_default();
        (t.start, t.people) = (Some(start), all);
        Ok(talk)
    }

    /// Every conversation that this device knows.
    pub fn private_talks(&self) -> Vec<PrivateTalk> {
        let all = self.private.talks.iter();
        all.map(|(id, t)| PrivateTalk {
            id: *id,
            people: t.people.clone(),
        })
        .collect()
    }

    /// Writes to `other`. Nothing has to be opened first. See
    /// [`MemberCore::private_write`].
    pub fn private_say(&mut self, other: &IdentityId, text: &str) -> Result<u64, CoreError> {
        self.check_private(&[*other])?;
        let talk = self.private_with(other);
        let mut both = vec![*other, self.identity()];
        both.sort_unstable();
        self.private.talks.entry(talk).or_default().people = both;
        let content = Content::Message {
            text: text.into(),
            reply_to: None,
        };
        self.private_write(&talk, content)
    }

    /// Writes something in a conversation. It goes out by itself as soon as
    /// it can, also after a restart. Returns its number.
    pub fn private_write(&mut self, talk: &Hash, content: Content) -> Result<u64, CoreError> {
        self.check_private(&[])?;
        self.check_content(talk, &content)?;
        let me = self.identity();
        let Some(t) = self.private.talks.get(talk) else {
            return Err(CoreError::NotFound("That conversation isn't here.".into()));
        };
        if !t.people.iter().any(|p| *p != me && self.is_person(p)) {
            return Err(CoreError::NotAllowed(
                "Nobody else in it is in this community any more.".into(),
            ));
        }
        let item = Item {
            talk: *talk,
            start: t.start,
            people: t.people.clone(),
            content,
            queued_ms: (self.clock)(),
            failed: None,
        };
        let p = &mut self.private;
        let n = p.next_item;
        p.kv.commit(vec![
            KvOp::Put(b"i".to_vec(), (n + 1).to_be_bytes().to_vec()),
            KvOp::Put(key(b"q/", &n.to_be_bytes()), item.encode()),
        ])?;
        p.next_item = n + 1;
        p.items.insert(n, item);
        self.run_private()?;
        Ok(n)
    }

    /// Whether `content` makes sense from this person, here and now.
    fn check_content(&self, talk: &Hash, content: &Content) -> Result<(), CoreError> {
        let text = match content {
            Content::Message { text, .. } | Content::Edit { text, .. } => Some(text),
            Content::Unknown { .. } => {
                return Err(CoreError::NotAllowed("Nobody could read that.".into()));
            }
            Content::React { emoji, .. } if emoji.is_empty() || emoji.len() > MAX_EMOJI => {
                return Err(CoreError::NotAllowed("A reaction is one emoji.".into()));
            }
            _ => None,
        };
        if text.is_some_and(|t| t.trim().is_empty()) {
            return Err(CoreError::NotFound("There's nothing to send.".into()));
        }
        if text.is_some_and(|t| t.len() > MAX_TEXT) {
            return Err(CoreError::Cannot(
                "That message is too long to send.".into(),
                "Split it into several messages.",
            ));
        }
        let Some(target) = content.target() else {
            return Ok(());
        };
        let there = self.private.letters.get(target).filter(|k| {
            let c = &k.letter().content;
            let shows = matches!(c, Content::Message { .. } | Content::Unknown { .. });
            shows && k.shown() != Shown::Deleted && k.letter().talk == *talk
        });
        let Some(k) = there else {
            return Err(CoreError::NotFound(
                "That message isn't there any more.".into(),
            ));
        };
        let own = matches!(content, Content::Edit { .. } | Content::Delete { .. });
        if own && k.letter().author != self.identity() {
            return Err(CoreError::NotAllowed(
                "Only whoever wrote a message can change it.".into(),
            ));
        }
        Ok(())
    }

    /// Tries again to send one that isn't signed yet and is marked as not
    /// sent.
    pub fn private_retry(&mut self, item: u64) -> Result<(), CoreError> {
        let now = (self.clock)();
        let p = &mut self.private;
        if let Some(i) = p.items.get_mut(&item) {
            i.failed = None;
            i.queued_ms = now;
            let put = KvOp::Put(key(b"q/", &item.to_be_bytes()), i.encode());
            p.kv.commit(vec![put])?;
        }
        self.run_private()
    }

    /// The same for one that is signed.
    pub fn private_retry_letter(&mut self, id: &LetterId) -> Result<(), CoreError> {
        let p = &mut self.private;
        let failed = p.posts.get(id).filter(|p| p.failed.is_some());
        if let Some(mut post) = failed.cloned() {
            post.failed = None;
            let me = p.me;
            post.stops.retain(|s| s.whose == me);
            p.look_astray(id, &post);
            let put = p.put_post(*id, post);
            p.kv.commit(vec![put])?;
        }
        self.run_private()
    }

    /// The conversation with `other`.
    pub fn private_view(&self, other: &IdentityId) -> PrivateView {
        self.private_view_of(&self.private_with(other))
    }

    /// A conversation.
    pub fn private_view_of(&self, talk: &Hash) -> PrivateView {
        let p = &self.private;
        let Some(t) = p.talks.get(talk) else {
            return PrivateView::default();
        };
        let ordered = p.in_order(talk);
        let absent = p.absent(t);
        // What is said about messages, the last word last.
        let mut numbers: BTreeMap<PublicKey, BTreeMap<u64, usize>> = BTreeMap::new();
        let mut edits: BTreeMap<(LetterId, IdentityId), &str> = BTreeMap::new();
        let mut reacts: BTreeMap<LetterId, BTreeMap<String, BTreeSet<IdentityId>>> =
            BTreeMap::new();
        for (_, k) in &ordered {
            let l = k.letter();
            let same = numbers.entry(l.device).or_default();
            *same.entry(l.n).or_default() += 1;
            match &l.content {
                Content::Edit { target, text } => {
                    edits.insert((*target, l.author), text);
                }
                Content::React { target, emoji, on } => {
                    let who = reacts.entry(*target).or_default();
                    let who = who.entry(emoji.clone()).or_default();
                    if *on {
                        who.insert(l.author);
                    } else {
                        who.remove(&l.author);
                    }
                }
                _ => {}
            }
        }
        let mut messages = Vec::new();
        for (id, k) in &ordered {
            let l = k.letter();
            let reply_to = match &l.content {
                Content::Message { reply_to, .. } => *reply_to,
                Content::Unknown { .. } => None,
                _ => continue,
            };
            let edit = edits.get(&(*id, l.author)).filter(|_| !k.deleted);
            let mut reactions = reacts.remove(id).unwrap_or_default();
            reactions.retain(|_, who| !who.is_empty() && !k.deleted);
            let same = numbers.get(&l.device).and_then(|n| n.get(&l.n));
            messages.push(PrivateMessage {
                id: *id,
                author: l.author,
                ts: l.ts,
                arrived: k.arrived,
                shown: edit.map_or_else(|| k.shown(), |t| Shown::Text((*t).into())),
                edited: edit.is_some(),
                reply_to,
                reactions,
                after_missing: l.parents.iter().any(|p| absent.contains(p)),
                twice: same.is_some_and(|n| *n > 1),
                state: self.letter_state(id, l),
            });
        }
        let gaps = numbers.values().map(|n| {
            let (first, last) = (n.keys().next(), n.keys().next_back());
            let all = last.zip(first).map_or(0, |(b, a)| b.saturating_sub(*a));
            all.saturating_sub(n.len() as u64 - 1)
        });
        let gaps = gaps.fold(0, u64::saturating_add);
        let unsent = p.items.iter().filter(|(_, i)| i.talk == *talk);
        let unsent = unsent.map(|(n, i)| Unsent {
            item: *n,
            content: i.content.clone(),
            state: match &i.failed {
                Some(why) => PrivateState::NotSent(why.clone()),
                None => PrivateState::Sending(self.private_waits().words()),
            },
        });
        PrivateView {
            people: t.people.clone(),
            messages,
            missing: gaps.max(absent.len() as u64).min(MANY),
            unsent: unsent.collect(),
        }
    }

    /// Where a letter of this device stands.
    fn letter_state(&self, id: &LetterId, l: &Letter) -> Option<PrivateState> {
        if l.device != self.profile.device.public() {
            return None;
        }
        let p = &self.private;
        let Some(post) = p.posts.get(id).filter(|post| !post.sent) else {
            return Some(PrivateState::Sent);
        };
        Some(match &post.failed {
            Some(why) => PrivateState::NotSent(why.clone()),
            None if post.stops.iter().any(|s| p.full.contains_key(&s.device)) => {
                PrivateState::Sending("too much is waiting for them already")
            }
            None => PrivateState::Sending(self.private_waits().words()),
        })
    }

    /// What a message said when it came. `None` if it is no message.
    pub fn private_shown(&self, id: &LetterId) -> Option<Shown> {
        let k = self.private.letters.get(id)?;
        let c = &k.letter().content;
        let shows = matches!(c, Content::Message { .. } | Content::Unknown { .. });
        shows.then(|| k.shown())
    }

    /// Deletes a letter on this device, and nowhere else. It doesn't come
    /// back: its ID stays.
    pub fn private_forget(&mut self, id: &LetterId) -> Result<(), CoreError> {
        let mut ops = Vec::new();
        let p = &mut self.private;
        let mut any = p.letters.get_mut(id).is_some_and(Kept::strip);
        any |= p.strip(id, &mut ops); // and what changed it
        p.commit(ops, any)
    }

    /// How many messages this device will never get: they waited more than
    /// 90 days, or for a device that was lost, or the server's disk was
    /// damaged. At most: some may be with another device of yours.
    pub fn private_missed(&self) -> u64 {
        self.private.missed
    }

    /// What came and can't be shown.
    pub fn private_unreadable(&self) -> Unreadable {
        let p = &self.private;
        let refused = p.held.values().filter(|h| h.refused).count() as u64;
        Unreadable {
            unopened: p.unopened,
            newer: p.newer,
            refused,
            waiting: p.held.len() as u64 - refused,
        }
    }

    /// Whether nothing is on its way to others.
    pub fn private_all_sent(&self) -> bool {
        self.private.items.is_empty() && self.private.posts.values().all(|p| p.sent)
    }

    /// Whether nothing is on its way to my own other devices either.
    pub fn private_all_done(&self) -> bool {
        self.private_all_sent() && self.private.todo.is_empty() && self.private.copies.is_empty()
    }

    /// Why something is still on its way.
    fn private_waits(&self) -> Waiting {
        if self.ended().is_some() {
            Waiting::Out
        } else if *self.auth() != AuthState::Ready {
            Waiting::Offline
        } else if self.is_removing() {
            Waiting::Removal
        } else {
            Waiting::CatchingUp
        }
    }

    /// Asks the server for what waits. After every sign-in.
    pub(crate) fn collect_private(&mut self) {
        self.private.disconnected();
        self.private.asked = Some(self.ticks());
        self.send_mail(&MailMsg::Collect);
    }

    fn send_mail(&mut self, m: &MailMsg) {
        let to = self.server_peer();
        let bytes = m.to_frame();
        self.queue_out(Out::Send { to, bytes });
    }

    /// Everything there is to do, in and out.
    pub(crate) fn run_private(&mut self) -> Result<(), CoreError> {
        let tick = self.ticks();
        if self.private.asked.is_some_and(|t| tick >= t + AGAIN) {
            self.private.asked = Some(tick);
            self.send_mail(&MailMsg::Collect);
        }
        if self.private.nothing_to_do() {
            return Ok(());
        }
        self.private_answers()?;
        // Not before this device knows everything that the server has
        // announced: it could be that a letter's author was put out, and the
        // word of that is still on its way.
        if self.caught_up() {
            self.private_in()?;
        }
        self.judge_private()?;
        self.check_receipts();
        if self.private.run.is_some() && self.caught_up() && !self.is_removing() {
            let queued = self.private.items.values().any(|i| i.failed.is_none());
            if queued || !self.private.astray.is_empty() || self.private_due() {
                let log = KeyLog::read(self.store());
                self.private_sign(Some(&log))?;
                self.private_astray(&log)?;
                self.private_out(&log)?;
            }
            return Ok(());
        }
        self.private_sign(None)
    }

    /// Asks a server that was started again whether it knows what it said
    /// it had.
    fn check_receipts(&mut self) {
        let tick = self.ticks();
        let p = &mut self.private;
        if p.unchecked.is_empty() || p.check_at.is_some_and(|t| tick < t + AGAIN) {
            return;
        }
        p.check_at = Some(tick);
        let receipts = p.unchecked.keys().take(MAX_IDS).copied().collect();
        self.send_mail(&MailMsg::Check { receipts });
    }

    /// What the server said about envelopes of ours, and those that it
    /// brought.
    fn private_answers(&mut self) -> Result<(), CoreError> {
        if self.private.heard.is_empty() {
            return Ok(());
        }
        let heard = std::mem::take(&mut self.private.heard);
        let (tick, now) = (self.ticks(), (self.clock)());
        // Whom this device knows to be there, whatever the server says.
        let mut there: BTreeSet<PublicKey> = BTreeSet::new();
        let gone = NotTaken::Gone;
        if heard
            .iter()
            .any(|m| matches!(m, MailMsg::NotTaken { why, .. } if *why == gone))
        {
            let stops = self.private.posts.values().flat_map(|p| &p.stops);
            let whose: BTreeSet<IdentityId> = stops.map(|s| s.whose).collect();
            for who in whose.iter().filter(|w| self.is_person(w)) {
                let devices = self.store().membership().devices_of(who);
                there.extend(devices.into_iter().map(|(d, _)| d));
            }
        }
        let mut changed: BTreeMap<LetterId, Post> = BTreeMap::new();
        let (mut ops, mut over) = (Vec::new(), Vec::new());
        let mut told = None;
        let p = &mut self.private;
        let me = p.me;
        for m in heard {
            match m {
                MailMsg::Hello { run } => {
                    p.run = Some(run);
                    p.asked = None;
                    for (id, post) in &p.posts {
                        if post.sent && now > post.written_ms.saturating_add(LONG_MS) {
                            // Nobody waits for it any more.
                            over.push(*id);
                            continue;
                        }
                        let mut post = post.clone();
                        let mut any = false;
                        for s in &mut post.stops {
                            let Some(t) = s.taken.filter(|t| t.run != run) else {
                                continue;
                            };
                            if s.whose == me {
                                // Those were only in its memory.
                                s.taken = None;
                                any = true;
                            } else if p.checked != Some(run) {
                                p.unchecked.insert(t.receipt, (*id, s.device));
                            }
                        }
                        if any {
                            changed.insert(*id, post);
                        }
                    }
                    if p.unchecked.is_empty() && p.checked != Some(run) {
                        p.checked = Some(run);
                        ops.push(KvOp::Put(b"c".to_vec(), run.to_vec()));
                    }
                }
                MailMsg::Checked { known, lost } => {
                    let asked = !p.unchecked.is_empty();
                    p.check_at = None;
                    for r in known {
                        p.unchecked.remove(&r);
                    }
                    for r in lost {
                        if let Some((letter, device)) = p.unchecked.remove(&r)
                            && let Some(post) = p.posts.get(&letter)
                        {
                            let post = changed.entry(letter).or_insert_with(|| post.clone());
                            for s in post.stops.iter_mut().filter(|s| s.device == device) {
                                s.taken = None;
                            }
                        }
                    }
                    if asked
                        && p.unchecked.is_empty()
                        && let Some(run) = p.run
                    {
                        p.checked = Some(run);
                        ops.push(KvOp::Put(b"c".to_vec(), run.to_vec()));
                    }
                }
                MailMsg::Mail { id, way, envelope } => {
                    // The server can say anything about both.
                    let hash = hash_blake3(&envelope);
                    let root = way.map(|w| w.root(&hash));
                    p.came.entry(id).or_insert((root, envelope));
                }
                MailMsg::Dropped { id, receipt } => {
                    if let Some((letter, device, _)) = p.flying.remove(&id)
                        && let Some(post) = p.posts.get(&letter)
                        && let Some(run) = p.run
                    {
                        let post = changed.entry(letter).or_insert_with(|| post.clone());
                        let envelope = id;
                        for s in post.stops.iter_mut().filter(|s| s.device == device) {
                            s.taken = Some(Taken {
                                run,
                                receipt,
                                envelope,
                            });
                        }
                        p.full.remove(&device);
                    }
                }
                MailMsg::NotTaken { id, why } => {
                    let Some((letter, device, _)) = p.flying.remove(&id) else {
                        continue;
                    };
                    if why == NotTaken::Full {
                        p.full.insert(device, tick + FULL_FOR);
                    } else {
                        p.not_before.insert((letter, device), tick + NO_FOR);
                    }
                    if why == NotTaken::Gone
                        && !there.contains(&device)
                        && let Some(post) = p.posts.get(&letter)
                    {
                        let post = changed.entry(letter).or_insert_with(|| post.clone());
                        post.stops.retain(|s| s.device != device);
                    }
                }
                MailMsg::Fetched { ids } => {
                    for id in ids {
                        if let Some((letter, device)) = p.copies.get(&id)
                            && let Some(post) = p.posts.get(letter)
                        {
                            let post = changed.entry(*letter).or_insert_with(|| post.clone());
                            post.stops.retain(|s| s.device != *device);
                        }
                    }
                }
                MailMsg::Missed { tally, count } => {
                    let before = if p.tally.0 == tally { p.tally.1 } else { 0 };
                    let more = count.saturating_sub(before);
                    p.missed = p.missed.saturating_add(more);
                    p.tally = (tally, count.max(before));
                    let mut e = Enc::new();
                    e.array(3).u64(p.missed).hash(&tally).u64(p.tally.1);
                    ops.push(KvOp::Put(b"m".to_vec(), e.into_bytes()));
                    told = Some((MailMsg::GotMissed { tally, count }, more));
                }
                _ => {} // not for an app
            }
        }
        // That a mailbox is full can be all that others waited for.
        for (id, post) in &p.posts {
            if !post.sent && post.failed.is_none() && p.is_sent(post) {
                changed.entry(*id).or_insert_with(|| post.clone());
            }
        }
        let mut sent = Vec::new();
        for (id, mut post) in changed {
            if !post.sent && p.is_sent(&post) {
                post.sent = true;
                sent.push(id);
            }
            p.look_astray(&id, &post);
            ops.push(p.put_post(id, post));
        }
        for id in over {
            p.forget_post(&id);
            ops.push(KvOp::Delete(key(b"p/", &id.0)));
        }
        p.kv.commit(ops)?;
        if let Some((got, more)) = told {
            self.send_mail(&got);
            if more > 0 {
                self.emit(CoreEvent::PrivateMissed(more));
            }
        }
        for id in sent {
            self.emit(CoreEvent::PrivateSent(id));
        }
        Ok(())
    }

    /// Opens what came, writes it down, and only then lets the server
    /// delete it.
    fn private_in(&mut self) -> Result<(), CoreError> {
        let came = std::mem::take(&mut self.private.came);
        if came.is_empty() {
            return Ok(());
        }
        let (me, now) = (self.identity(), (self.clock)());
        let community = self.store().community();
        let info = envelope_info(&community, &self.profile.device.public());
        let had = self.store().membership().heads();
        let mut ops = Vec::new();
        let ids: Vec<EnvelopeId> = came.keys().copied().collect();
        for (id, (root, envelope)) in came {
            let engine = self.groups.engine();
            let opened = split(&envelope);
            let opened = opened.and_then(|(kem, ct)| engine.open_sealed(&info, kem, ct));
            let plain = opened.as_deref().and_then(unpad);
            let p = &mut self.private;
            let letter = match plain.map(Signed::decode) {
                Some(Ok(l)) if l.letter().community == community => l,
                Some(Err(Unread::Newer)) => {
                    ops.extend(p.cant_read(&id, plain, now));
                    continue;
                }
                _ => {
                    ops.extend(p.cant_read(&id, None, now));
                    continue;
                }
            };
            if !letter.letter().people.contains(&me) {
                ops.extend(p.cant_read(&id, None, now));
                continue;
            }
            let lid = letter.id();
            // Somebody else in a group can hand a letter over without what
            // it said. That must not keep the real one out.
            let known = p.letters.get(&lid);
            if known.is_some_and(|k| k.deleted || !k.signed.is_bare() || letter.is_bare()) {
                continue;
            }
            let bare = |h: &Held| h.letter.is_bare() && !letter.is_bare();
            if p.held.get(&lid).is_some_and(bare) {
                p.held.remove(&lid);
            }
            let held = p.held.entry(lid).or_insert_with(|| Held {
                letter,
                arrived: now,
                had: had.clone(),
                root: None,
                refused: false,
            });
            // It may come a second time, and then with a proof.
            held.root = held.root.or(root);
            ops.push(KvOp::Put(key(b"w/", &lid.0), held.encode()));
            p.judged = None;
        }
        self.groups.maybe_kill(Kill::BeforeMailKept)?;
        self.private.kv.commit(ops)?;
        self.groups.maybe_kill(Kill::BeforeGot)?;
        for ids in ids.chunks(MAX_IDS) {
            let ids = ids.to_vec();
            self.send_mail(&MailMsg::Got { ids });
        }
        Ok(())
    }

    /// Looks at what doesn't count yet, whenever something is known that
    /// could change that.
    fn judge_private(&mut self) -> Result<(), CoreError> {
        if self.private.held.is_empty() {
            return Ok(());
        }
        let store = self.store();
        let known = (store.membership().graph().len(), store.statement_ids());
        if self.private.judged.as_ref() == Some(&known) {
            return Ok(());
        }
        let now = (self.clock)();
        let mut counts = Vec::new();
        let mut refused = BTreeSet::new();
        for (id, h) in &self.private.held {
            let l = h.letter.letter();
            let standing = store.letter_standing(&Claim {
                author: &l.author,
                device: &l.device,
                heads: &l.heads,
                had: &h.had,
                root: h.root.as_ref(),
            });
            match standing {
                Standing::Counts => counts.push((l.ts, l.n, *id)),
                Standing::Refused => {
                    refused.insert(*id);
                }
                Standing::Waits => {}
            }
        }
        counts.sort_unstable();
        let p = &mut self.private;
        p.judged = Some(known);
        let (mut ops, mut compact, mut new) = (Vec::new(), false, Vec::new());
        for (_, _, id) in counts {
            let Some(h) = p.held.remove(&id) else {
                continue;
            };
            ops.push(KvOp::Delete(key(b"w/", &id.0)));
            new.push((h.letter.letter().talk, id));
            compact |= p.keep(h.letter, h.arrived, &mut ops);
        }
        // The oldest go first, and all of them some day.
        let mut old: Vec<(u64, LetterId)> = Vec::new();
        for (id, h) in &mut p.held {
            h.refused = refused.contains(id);
            old.push((h.arrived, *id));
        }
        old.sort_unstable();
        let many = old.len().saturating_sub(MAX_HELD);
        for (n, (arrived, id)) in old.into_iter().enumerate() {
            if n < many || now > arrived.saturating_add(LONG_MS) {
                p.held.remove(&id);
                ops.push(KvOp::Delete(key(b"w/", &id.0)));
                ops.push(p.one_more_unopened());
            }
        }
        p.commit(ops, compact)?;
        for (talk, id) in new {
            self.emit(CoreEvent::Private { talk, id });
        }
        Ok(())
    }

    /// Numbers and signs what waits. There is a `log` once nothing the server
    /// announced is missing here: a device that was just removed isn't
    /// written to.
    fn private_sign(&mut self, log: Option<&KeyLog>) -> Result<(), CoreError> {
        let now = (self.clock)();
        let queued = self.private.items.iter();
        let queued = queued.filter(|(_, i)| i.failed.is_none());
        let queued: Vec<u64> = queued.map(|(n, _)| *n).collect();
        if queued.is_empty() {
            return Ok(());
        }
        let (me, community) = (self.identity(), self.store().community());
        let device = self.profile.device.public();
        let (mut ops, mut numbers) = (Vec::new(), BTreeMap::new());
        let mut compact = false;
        for n in queued {
            let Some(item) = self.private.items.get(&n).cloned() else {
                continue;
            };
            let mut why = None;
            if now.saturating_sub(item.queued_ms) >= self.outbox_limit_ms {
                why = Some(self.private_waits().expired(self.outbox_limit_ms));
            } else if let Some(log) = log {
                let mut others = item.people.iter().filter(|p| **p != me);
                if !others.any(|p| self.is_person(p)) {
                    why = Some("They aren't in this community any more.".into());
                } else {
                    let stops = self.private_stops(log, &item.people);
                    if stops.iter().all(|s| s.whose == me) {
                        continue; // they never signed in yet
                    }
                    let heads = self.store().membership().heads();
                    if heads.len() > MAX_HEADS {
                        continue; // the server ties them together
                    }
                    let mut to: Vec<PublicKey> = stops.iter().map(|s| s.device).collect();
                    to.push(device);
                    let counter = key(b"n/", &item.talk.0);
                    let p = &mut self.private;
                    let before = numbers.get(&item.talk).copied();
                    let number = before.unwrap_or_else(|| number(p.kv.get(&counter))) + 1;
                    numbers.insert(item.talk, number);
                    let letter = Letter {
                        community,
                        talk: item.talk,
                        start: item.start,
                        people: item.people,
                        author: me,
                        device,
                        n: number,
                        parents: p.parents(&item.talk, &device),
                        heads,
                        devices: devices_hash(&to),
                        ts: item.queued_ms,
                        content: item.content,
                    };
                    let salt = random_bytes().map_err(|_| CoreError::NoRandomness)?;
                    let letter = letter.sign(&self.profile.device, &salt);
                    let post = Post {
                        sent: false,
                        written_ms: now,
                        failed: None,
                        stops,
                    };
                    let id = letter.id();
                    ops.push(KvOp::Put(counter, number.to_be_bytes().to_vec()));
                    ops.push(KvOp::Delete(key(b"q/", &n.to_be_bytes())));
                    ops.push(p.put_post(id, post));
                    p.items.remove(&n);
                    compact |= p.keep(letter, now, &mut ops);
                    continue;
                }
            }
            if let Some(i) = self.private.items.get_mut(&n)
                && why.is_some()
            {
                i.failed = why;
                ops.push(KvOp::Put(key(b"q/", &n.to_be_bytes()), i.encode()));
            }
        }
        self.private.commit(ops, compact)?;
        self.groups.maybe_kill(Kill::BeforeDrop)
    }

    /// The devices that something for `people` goes to: theirs, and mine but
    /// this one. A device without a key package never signed in; it starts
    /// without earlier messages. Whoever isn't here any more gets nothing.
    fn private_stops(&self, log: &KeyLog, people: &[IdentityId]) -> Vec<Stop> {
        let view = self.store().membership();
        let mut stops = Vec::new();
        for who in people.iter().filter(|p| self.is_person(p)) {
            for (device, _) in view.devices_of(who) {
                let mut kps = log.kps.get(&device).into_iter().flatten();
                let there = kps.any(|k| k.identity == *who);
                if device != self.profile.device.public() && there {
                    stops.push(Stop {
                        device,
                        whose: *who,
                        taken: None,
                    });
                }
            }
        }
        stops
    }

    /// Letters whose devices were all gone by the time they were handed
    /// over: to the ones that their people have now, if they are still here.
    fn private_astray(&mut self, log: &KeyLog) -> Result<(), CoreError> {
        let me = self.identity();
        for id in std::mem::take(&mut self.private.astray) {
            let letter = self.private.letters.get(&id);
            let (Some(l), Some(post)) = (letter, self.private.posts.get(&id)) else {
                continue;
            };
            let people = l.letter().people.clone();
            let mut post = post.clone();
            let mut others = people.iter().filter(|p| **p != me);
            if others.any(|p| self.is_person(p)) {
                let theirs = self.private_stops(log, &people).into_iter();
                post.stops.extend(theirs.filter(|s| s.whose != me));
                if post.only_mine(&me) {
                    self.private.astray.insert(id); // none is ready yet
                    continue;
                }
            } else {
                post.failed = Some("They aren't in this community any more.".into());
            }
            let op = self.private.put_post(id, post);
            self.private.kv.commit(vec![op])?;
        }
        Ok(())
    }

    /// Whether something can be handed over now.
    fn private_due(&mut self) -> bool {
        let tick = self.ticks();
        let p = &mut self.private;
        p.flying.retain(|_, (_, _, at)| tick < *at + AGAIN);
        !p.next(tick).is_empty()
    }

    /// Seals and hands over what the server doesn't have yet.
    fn private_out(&mut self, log: &KeyLog) -> Result<(), CoreError> {
        let (tick, now) = (self.ticks(), (self.clock)());
        let next = self.private.next(tick);
        let community = self.store().community();
        for (id, device) in next {
            let p = &self.private;
            let mut stops = p.posts.get(&id).into_iter().flat_map(|p| &p.stops);
            let whose = stops.find(|s| s.device == device).map(|s| s.whose);
            let plain = p.letters.get(&id).and_then(|k| pad(&k.signed.bytes()));
            let info = envelope_info(&community, &device);
            let sealed = whose.zip(plain).and_then(|(identity, plain)| {
                let to = Leaf { identity, device };
                let engine = self.groups.engine();
                engine.seal_to(log, &to, now, &info, &plain)
            });
            let Some(sealed) = sealed else {
                let again = tick + NO_FOR;
                self.private.not_before.insert((id, device), again);
                continue;
            };
            let envelope = join(sealed);
            let e = hash_blake3(&envelope);
            self.private.flying.insert(e, (id, device, tick));
            let to = device;
            self.send_mail(&MailMsg::Drop { to, envelope });
        }
        Ok(())
    }
}
