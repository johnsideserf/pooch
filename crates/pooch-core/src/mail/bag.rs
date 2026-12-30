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
//! q/<item:u64be>    [other, text, queued_ms, reason / null]: not signed yet
//! p/<letter>        [sent, written_ms, reason / null,
//!                    [[device, own, [run, n, envelope] / null]…]]:
//!                   which devices one of yours is handed over for
//! n/<conversation>  the last number used in it
//! i                 next item (u64 BE)
//! m                 [letters that waited too long for this device, the
//!                    server's last count of them, how many it said]
//! ```
//!
//! **Out.** A message waits as text until this device is connected and
//! knows everything the server announced, exactly like one in the
//! [`crate::outbox`]. Then it is numbered, signed and written down in one
//! transaction, with the devices it is for, and sealed to each. It is
//! "sent" once the server has it for the other person. (If one of their
//! mailboxes is full, the others count, and that one is tried again.)
//!
//! **In.** What comes is opened, judged and written down, and only then
//! does the server hear that it can delete it. It counts if the signature
//! is right, both people are named in it, this device's person is one of
//! them, and its device was its author's, and the author a member, in the
//! community as it was when the envelope came (`at`). Everything else is
//! dropped without a word to anybody.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap};
use std::path::Path;

use pooch_crypto::PublicKey;
use pooch_group::chain::{KeyLog, KpRec};
use pooch_store::{KvOp, KvStore};
use pooch_wire::codec::{Dec, Enc};
use pooch_wire::{EntryId, Hash, IdentityId, WireError};

use super::letter::{
    Content, Letter, LetterId, MAX_HEADS, MAX_PARENTS, MAX_TEXT, Signed, conversation,
    devices_hash, envelope_info, join, pad, split, unpad,
};
use super::{EnvelopeId, KEEP_DAYS, MailMsg, NotTaken};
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

/// Where one of your messages stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PrivateState {
    /// On its way, or waiting, and for what.
    Sending(&'static str),
    /// The server has it for the other person.
    Sent,
    /// Gave up, and why.
    NotSent(String),
}

/// What there is to see of a letter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Shown {
    /// Its text.
    Text(String),
    /// It was deleted here.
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
    /// `None` for one that this device didn't write.
    pub state: Option<PrivateState>,
}

/// A letter that is kept.
#[derive(Clone, Debug)]
struct Kept {
    letter: Letter,
    arrived: u64,
    /// What it said is gone from this device.
    deleted: bool,
}

impl Kept {
    fn shown(&self) -> Shown {
        match &self.letter.content {
            _ if self.deleted => Shown::Deleted,
            Content::Message { text } => Shown::Text(text.clone()),
            Content::Unknown { .. } => Shown::NeedsNewer,
        }
    }

    fn encode(arrived: u64, deleted: bool, bytes: &[u8]) -> Vec<u8> {
        let mut e = Enc::new();
        e.array(3).u64(arrived).bool(deleted).bytes(bytes);
        e.into_bytes()
    }

    fn decode(b: &[u8]) -> Result<(Kept, &[u8]), WireError> {
        let mut d = Dec::new(b);
        d.array_of(3)?;
        let (arrived, deleted) = (d.u64()?, d.bool()?);
        let bytes = d.bytes()?;
        let letter = if deleted {
            Letter::read(bytes)?
        } else {
            let s = Signed::restore(bytes);
            let s = s.map_err(|_| WireError::Shape("not a letter".into()))?;
            s.into_parts().1
        };
        let k = Kept {
            letter,
            arrived,
            deleted,
        };
        Ok((k, bytes))
    }
}

/// One of yours that isn't signed yet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unsent {
    /// Its number.
    pub item: u64,
    /// The text.
    pub text: String,
    /// Where it stands.
    pub state: PrivateState,
}

/// A conversation with one person.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PrivateView {
    /// In order: every message after those its author had seen.
    pub messages: Vec<PrivateMessage>,
    /// Not signed yet, oldest first.
    pub unsent: Vec<Unsent>,
    /// Messages that must exist, because later ones by the same device are
    /// here, and that never came.
    pub missing: u64,
}

#[derive(Clone, Debug)]
struct Item {
    other: IdentityId,
    text: String,
    queued_ms: u64,
    failed: Option<String>,
}

/// A device that a letter is for.
#[derive(Clone, Debug)]
struct Stop {
    device: PublicKey,
    /// One of my own. The server doesn't write those down, so this app
    /// remembers them until they were fetched.
    own: bool,
    taken: Option<Taken>,
}

/// The server has it: see [`super::letter::Runs`].
#[derive(Clone, Copy, Debug)]
struct Taken {
    run: [u8; 16],
    n: u64,
    envelope: EnvelopeId,
}

#[derive(Clone, Debug)]
struct Post {
    sent: bool,
    written_ms: u64,
    failed: Option<String>,
    stops: Vec<Stop>,
}

enum Came {
    Sealed(Vec<u8>),
    Open(Box<Signed>),
}

/// The private messages of a member profile.
pub struct Private {
    kv: KvStore,
    letters: BTreeMap<LetterId, Kept>,
    talks: BTreeMap<Hash, BTreeSet<LetterId>>,
    /// Letters that nothing here follows, by conversation.
    ends: BTreeMap<Hash, BTreeSet<LetterId>>,
    /// Every letter that another one follows.
    followed: BTreeSet<LetterId>,
    items: BTreeMap<u64, Item>,
    next_item: u64,
    posts: BTreeMap<LetterId, Post>,
    missed: u64,
    /// The last count of them, and how many of it are in `missed`.
    tally: (Hash, u64),
    /// What the server has to get yet.
    todo: BTreeSet<(LetterId, PublicKey)>,
    /// Which copy for a device of mine an envelope that the server has is.
    copies: BTreeMap<EnvelopeId, (LetterId, PublicKey)>,
    /// Letters for devices that are all gone.
    astray: BTreeSet<LetterId>,
    // This connection:
    ready: bool,
    /// When it asked for what waits, until the server answers.
    asked: Option<u64>,
    flying: BTreeMap<EnvelopeId, (LetterId, PublicKey, u64)>,
    not_before: BTreeMap<(LetterId, PublicKey), u64>,
    full: BTreeSet<(LetterId, PublicKey)>,
    heard: Vec<MailMsg>,
    came: BTreeMap<EnvelopeId, (Vec<EntryId>, Came)>,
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

/// The key package that `device` signed last: the one whose private key it
/// will still have for longest.
pub(crate) fn latest_kp<'a>(log: &'a KeyLog, device: &PublicKey) -> Option<&'a KpRec> {
    log.kps.get(device)?.last()
}

fn number(b: Option<&[u8]>) -> u64 {
    b.and_then(|b| <[u8; 8]>::try_from(b).ok())
        .map_or(0, u64::from_be_bytes)
}

impl Item {
    fn encode(&self) -> Vec<u8> {
        let mut e = Enc::new();
        e.array(4)
            .hash(&self.other)
            .str(&self.text)
            .u64(self.queued_ms);
        e.opt(&self.failed, |e, r| {
            e.str(r);
        });
        e.into_bytes()
    }

    fn decode(b: &[u8]) -> Result<Item, WireError> {
        let mut d = Dec::new(b);
        d.array_of(4)?;
        Ok(Item {
            other: d.hash()?,
            text: d.str()?,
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
            e.array(3).key(&s.device).bool(s.own);
            e.opt(&s.taken, |e, t| {
                e.array(3).bytes(&t.run).u64(t.n).hash(&t.envelope);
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
                    own: d.bool()?,
                    taken: d.opt(|d| {
                        d.array_of(3)?;
                        let run = <[u8; 16]>::try_from(d.bytes()?);
                        Ok(Taken {
                            run: run.map_err(|_| WireError::Shape("run".into()))?,
                            n: d.u64()?,
                            envelope: d.hash()?,
                        })
                    })?,
                })
            })?,
        })
    }
}

impl Private {
    /// Opens (or creates) them in a profile folder.
    pub(crate) fn open(dir: &Path) -> Result<Private, CoreError> {
        let path = dir.join(FILE);
        let (kv, _repair) = KvStore::open(&path)?;
        let bad = |e: WireError| CoreError::corrupt(&path, &e.to_string());
        let mut p = Private {
            letters: BTreeMap::new(),
            talks: BTreeMap::new(),
            ends: BTreeMap::new(),
            followed: BTreeSet::new(),
            items: BTreeMap::new(),
            next_item: number(kv.get(b"i")).max(1),
            posts: BTreeMap::new(),
            missed: 0,
            tally: (Hash::ZERO, 0),
            todo: BTreeSet::new(),
            copies: BTreeMap::new(),
            astray: BTreeSet::new(),
            ready: false,
            asked: None,
            flying: BTreeMap::new(),
            not_before: BTreeMap::new(),
            full: BTreeSet::new(),
            heard: Vec::new(),
            came: BTreeMap::new(),
            kv,
        };
        if let Some(b) = p.kv.get(b"m") {
            let mut d = Dec::new(b);
            let mut read = || {
                d.array_of(3)?;
                Ok((d.u64()?, (d.hash()?, d.u64()?)))
            };
            (p.missed, p.tally) = read().map_err(bad)?;
        }
        let mut letters = Vec::new();
        for (k, v) in p.kv.scan(b"l/") {
            let id = Hash::from_slice(&k[2..]).unwrap_or(Hash::ZERO);
            letters.push((id, Kept::decode(v).map_err(bad)?.0));
        }
        for (k, v) in p.kv.scan(b"q/") {
            let item = Item::decode(v).map_err(bad)?;
            p.items.insert(number(Some(&k[2..])), item);
        }
        let mut posts = Vec::new();
        for (k, v) in p.kv.scan(b"p/") {
            let id = Hash::from_slice(&k[2..]).unwrap_or(Hash::ZERO);
            posts.push((id, Post::decode(v).map_err(bad)?));
        }
        for (id, l) in letters {
            p.know(id, l);
        }
        for (id, post) in posts {
            if post.stops.iter().all(|s| s.own) && !post.sent && post.failed.is_none() {
                p.astray.insert(id);
            }
            p.put_post(id, post);
        }
        Ok(p)
    }

    fn know(&mut self, id: LetterId, l: Kept) {
        let talk = l.letter.talk;
        let ends = self.ends.entry(talk).or_default();
        for parent in &l.letter.parents {
            ends.remove(parent);
            self.followed.insert(*parent);
        }
        if !self.followed.contains(&id) {
            ends.insert(id);
        }
        self.talks.entry(talk).or_default().insert(id);
        self.letters.insert(id, l);
    }

    /// Keeps a letter from now on: what to write down for it.
    fn keep(&mut self, s: Signed, arrived: u64) -> KvOp {
        let (id, letter, bytes) = s.into_parts();
        let deleted = false;
        let op = KvOp::Put(key(b"l/", &id.0), Kept::encode(arrived, deleted, &bytes));
        self.know(
            id,
            Kept {
                letter,
                arrived,
                deleted,
            },
        );
        op
    }

    /// The bytes of a letter as they were signed, unless it was deleted.
    fn signed_bytes(&self, id: &LetterId) -> Option<&[u8]> {
        let (kept, bytes) = Kept::decode(self.kv.get(&key(b"l/", &id.0))?).ok()?;
        (!kept.deleted).then_some(bytes)
    }

    /// Lets go of what a letter said: what to write down for that.
    fn strip(&mut self, id: &LetterId) -> Option<KvOp> {
        let k = self.letters.get_mut(id).filter(|k| !k.deleted)?;
        k.deleted = true;
        let (kind, body) = (0, Vec::new());
        k.letter.content = Content::Unknown { kind, body };
        let left = Kept::encode(k.arrived, true, &k.letter.fields());
        Some(KvOp::Put(key(b"l/", &id.0), left))
    }

    /// A letter as it was signed (tests).
    #[cfg(test)]
    pub(crate) fn letter(&self, id: &LetterId) -> &Letter {
        &self.letters[id].letter
    }

    /// Where everything stands (tests).
    #[cfg(test)]
    pub(crate) fn describe(&self) -> String {
        let posts = self.posts.values();
        let open = posts.filter(|p| !p.sent || p.stops.iter().any(|s| s.own || s.taken.is_none()));
        format!(
            "ready {} items {} todo {} flying {} copies {} astray {} came {} open {:?}",
            self.ready,
            self.items.len(),
            self.todo.len(),
            self.flying.len(),
            self.copies.len(),
            self.astray.len(),
            self.came.len(),
            open.collect::<Vec<_>>()
        )
    }

    fn nothing_to_do(&self) -> bool {
        self.items.values().all(|i| i.failed.is_some())
            && self.heard.is_empty()
            && self.came.is_empty()
            && self.todo.is_empty()
            && self.astray.is_empty()
    }

    /// The connection is new, or gone.
    pub(crate) fn disconnected(&mut self) {
        self.ready = false;
        self.asked = None;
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
                Some(t) if s.own => {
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

    /// Every message after its parents, and otherwise by the clock.
    fn in_order(&self, talk: &Hash) -> Vec<(LetterId, &Kept)> {
        let Some(all) = self.talks.get(talk) else {
            return Vec::new();
        };
        let mut waits: BTreeMap<LetterId, usize> = BTreeMap::new();
        let mut after: BTreeMap<LetterId, Vec<LetterId>> = BTreeMap::new();
        let mut ready = BinaryHeap::new();
        let ts = |id: &LetterId| self.letters.get(id).map_or(0, |l| l.letter.ts);
        for id in all {
            let parents = self.letters.get(id).into_iter();
            let parents = parents.flat_map(|l| &l.letter.parents);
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

    /// What to hand over next: for the other person first, and in the order
    /// of writing.
    fn next(&self, tick: u64) -> Vec<(bool, LetterId, PublicKey)> {
        let on_the_way: BTreeSet<_> = self.flying.values().map(|(l, d, _)| (*l, *d)).collect();
        let due = self.todo.iter().filter(|to| {
            !on_the_way.contains(to) && self.not_before.get(to).is_none_or(|t| tick >= *t)
        });
        let own = |id: &LetterId, device: &PublicKey| {
            let post = self.posts.get(id);
            post.is_some_and(|p| p.stops.iter().any(|s| s.device == *device && s.own))
        };
        let mut next: Vec<_> = due.map(|(id, d)| (own(id, d), *id, *d)).collect();
        let written = |id: &LetterId| {
            let l = self.letters.get(id).map(|k| &k.letter);
            l.map(|l| (l.ts, l.n))
        };
        next.sort_by_key(|(own, id, _)| (*own, written(id)));
        next.truncate(FLYING.saturating_sub(self.flying.len()));
        next
    }

    /// Whether the server has it for the other person: for each of their
    /// devices, but those whose mailbox is full if there are others.
    fn is_sent(&self, id: &LetterId, post: &Post) -> bool {
        let mut theirs = post.stops.iter().filter(|s| !s.own).peekable();
        theirs.clone().any(|s| s.taken.is_some())
            && theirs.all(|s| s.taken.is_some() || self.full.contains(&(*id, s.device)))
    }
}

impl MemberCore {
    /// Whether this device may write to `other` at all.
    fn check_private(&self, other: &IdentityId) -> Result<(), CoreError> {
        self.check_in()?;
        let me = self.identity();
        let view = self.store().membership();
        let state = self.state();
        let person = |id: &IdentityId| {
            state.is_member(id)
                && !state.servers.contains(id)
                && view.identities().agent_of(view.graph(), id).is_none()
        };
        if *other == me || !person(other) || !person(&me) {
            return Err(CoreError::NotAllowed(
                "This works only between two people in the community.".into(),
            ));
        }
        Ok(())
    }

    /// Writes to `other`. It goes out by itself as soon as it can, also
    /// after a restart. Nothing has to be opened first. Returns its number.
    pub fn private_say(&mut self, other: &IdentityId, text: &str) -> Result<u64, CoreError> {
        self.check_private(other)?;
        if text.trim().is_empty() {
            return Err(CoreError::NotFound("There's nothing to send.".into()));
        }
        if text.len() > MAX_TEXT {
            return Err(CoreError::Cannot(
                "That message is too long to send.".into(),
                "Split it into several messages.",
            ));
        }
        let item = Item {
            other: *other,
            text: text.into(),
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

    /// Tries again to send one that is marked as not sent.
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

    /// The conversation with `other`.
    pub fn private_view(&self, other: &IdentityId) -> PrivateView {
        let community = self.store().community();
        let talk = conversation(&community, &[*other, self.identity()], None);
        let p = &self.private;
        let mut numbers: BTreeMap<PublicKey, BTreeSet<u64>> = BTreeMap::new();
        let messages = p.in_order(&talk).into_iter().map(|(id, k)| {
            let l = &k.letter;
            numbers.entry(l.device).or_default().insert(l.n);
            let mine = l.device == self.profile.device.public();
            let post = p.posts.get(&id);
            let sent = post.is_none_or(|post| post.sent);
            PrivateMessage {
                id,
                author: l.author,
                ts: l.ts,
                arrived: k.arrived,
                shown: k.shown(),
                state: mine.then(|| match post.and_then(|p| p.failed.clone()) {
                    Some(why) => PrivateState::NotSent(why),
                    None if sent => PrivateState::Sent,
                    None if p.full.iter().any(|(l, _)| *l == id) => {
                        PrivateState::Sending("too much is waiting for them already")
                    }
                    None => PrivateState::Sending(self.private_waits().words()),
                }),
            }
        });
        let messages = messages.collect();
        let missing = numbers.values().map(|n| match (n.first(), n.last()) {
            (Some(a), Some(b)) => (b - a + 1).saturating_sub(n.len() as u64),
            _ => 0,
        });
        let unsent = p.items.iter().filter(|(_, i)| i.other == *other);
        PrivateView {
            messages,
            missing: missing.sum(),
            unsent: unsent
                .map(|(n, i)| Unsent {
                    item: *n,
                    text: i.text.clone(),
                    state: match &i.failed {
                        Some(why) => PrivateState::NotSent(why.clone()),
                        None => PrivateState::Sending(self.private_waits().words()),
                    },
                })
                .collect(),
        }
    }

    /// What one letter says.
    pub fn private_shown(&self, id: &LetterId) -> Option<Shown> {
        self.private.letters.get(id).map(Kept::shown)
    }

    /// Deletes a letter on this device, and nowhere else. It doesn't come
    /// back: its ID stays.
    pub fn private_forget(&mut self, id: &LetterId) -> Result<(), CoreError> {
        let p = &mut self.private;
        match p.strip(id) {
            Some(op) => Ok(p.kv.commit_and_compact(vec![op])?),
            None => Ok(()),
        }
    }

    /// How many messages waited more than 90 days for this device and were
    /// deleted.
    pub fn private_missed(&self) -> u64 {
        self.private.missed
    }

    /// Whether nothing is on its way to the other person.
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
        if self
            .private
            .asked
            .is_some_and(|t| self.ticks() >= t + AGAIN)
        {
            self.collect_private();
        }
        if self.private.nothing_to_do() {
            return Ok(());
        }
        self.private_answers()?;
        self.private_in()?;
        if self.private.ready && self.caught_up() && !self.is_removing() {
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

    /// What the server said about envelopes of ours.
    fn private_answers(&mut self) -> Result<(), CoreError> {
        if self.private.heard.is_empty() {
            return Ok(());
        }
        let (tick, now) = (self.ticks(), (self.clock)());
        let mut changed: BTreeMap<LetterId, Post> = BTreeMap::new();
        let (mut ops, mut over) = (Vec::new(), Vec::new());
        let mut told = None;
        let p = &mut self.private;
        for m in std::mem::take(&mut p.heard) {
            match m {
                MailMsg::Hello { runs } => {
                    p.ready = true;
                    p.asked = None;
                    let lost = |s: &Stop| {
                        s.taken.is_some_and(|t| match s.own {
                            true => runs.now() != Some(t.run),
                            false => !runs.know(&t.run, t.n),
                        })
                    };
                    let long = u64::from(KEEP_DAYS + 1) * DAY_MS;
                    for (id, post) in &p.posts {
                        if post.sent && now > post.written_ms.saturating_add(long) {
                            // It can't be waiting on the server any more.
                            over.push(*id);
                        } else if post.stops.iter().any(lost) {
                            let mut post = post.clone();
                            for s in post.stops.iter_mut().filter(|s| lost(s)) {
                                s.taken = None;
                            }
                            changed.insert(*id, post);
                        }
                    }
                }
                MailMsg::Mail { id, at, envelope } => {
                    let new = (at, Came::Sealed(envelope));
                    p.came.entry(id).or_insert(new);
                }
                MailMsg::Dropped { id, run, n } => {
                    if let Some((letter, device, _)) = p.flying.remove(&id)
                        && let Some(post) = p.posts.get(&letter)
                    {
                        let post = changed.entry(letter).or_insert_with(|| post.clone());
                        let envelope = id;
                        for s in post.stops.iter_mut().filter(|s| s.device == device) {
                            s.taken = Some(Taken { run, n, envelope });
                        }
                        p.full.remove(&(letter, device));
                    }
                }
                MailMsg::NotTaken { id, why } => {
                    let Some((letter, device, _)) = p.flying.remove(&id) else {
                        continue;
                    };
                    let wait = if why == NotTaken::Full {
                        p.full.insert((letter, device));
                        FULL_FOR
                    } else {
                        NO_FOR
                    };
                    p.not_before.insert((letter, device), tick + wait);
                    if let Some(post) = p.posts.get(&letter) {
                        let post = changed.entry(letter).or_insert_with(|| post.clone());
                        if why == NotTaken::Gone {
                            post.stops.retain(|s| s.device != device);
                        }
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
        let mut sent = Vec::new();
        for (id, mut post) in changed {
            if !post.sent && p.is_sent(&id, &post) {
                post.sent = true;
                sent.push(id);
            }
            if post.stops.iter().all(|s| s.own) && !post.sent {
                p.astray.insert(id);
            }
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

    /// Opens and judges what came, writes down what counts, and only then
    /// lets the server delete it.
    fn private_in(&mut self) -> Result<(), CoreError> {
        if self.private.came.is_empty() {
            return Ok(());
        }
        let me = self.identity();
        let community = self.store().community();
        let info = envelope_info(&community, &self.profile.device.public());
        let mut done = Vec::new();
        let mut new: BTreeMap<LetterId, Signed> = BTreeMap::new();
        for (id, (at, came)) in std::mem::take(&mut self.private.came) {
            let letter = match came {
                Came::Open(l) => Some(l),
                Came::Sealed(e) => split(&e)
                    .and_then(|(kem, ct)| self.groups.engine().open_sealed(&info, kem, ct))
                    .and_then(|plain| Signed::decode(unpad(&plain)?).ok())
                    .map(Box::new),
            };
            let Some(letter) = letter else {
                done.push(id);
                continue;
            };
            if !at.iter().all(|h| self.store().contains(h)) {
                // The log comes on the same connection: wait for it.
                self.private.came.insert(id, (at, Came::Open(letter)));
                continue;
            }
            done.push(id);
            if self.private.letters.contains_key(&letter.id()) {
                continue;
            }
            let l = letter.letter();
            let view = self.store().membership();
            if l.community == community
                && l.people.contains(&me)
                && view.device_valid_at(&l.author, &l.device, &at)
                && view.state_shared(&at).is_member(&l.author)
            {
                new.insert(letter.id(), *letter);
            }
        }
        self.groups.maybe_kill(Kill::BeforeMailKept)?;
        let puts = std::mem::take(&mut new).into_iter();
        let now = (self.clock)();
        let mut came = Vec::new();
        let mut ops = Vec::new();
        for (id, l) in puts {
            let with = l.letter().people.iter().find(|p| **p != me).copied();
            came.push((id, with.unwrap_or(me)));
            ops.push(self.private.keep(l, now));
        }
        self.private.kv.commit(ops)?;
        self.groups.maybe_kill(Kill::BeforeGot)?;
        for (id, with) in came {
            self.emit(CoreEvent::Private { with, id });
        }
        for ids in done.chunks(super::MAX_IDS) {
            let ids = ids.to_vec();
            self.send_mail(&MailMsg::Got { ids });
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
        let (mut ops, mut numbers) = (Vec::new(), BTreeMap::new());
        for n in queued {
            let Some(item) = self.private.items.get(&n).cloned() else {
                continue;
            };
            let mut why = None;
            if now.saturating_sub(item.queued_ms) >= self.outbox_limit_ms {
                why = Some(self.private_waits().expired(self.outbox_limit_ms));
            } else if let Some(log) = log {
                if self.check_private(&item.other).is_err() {
                    why = Some("They aren't in this community any more.".into());
                } else {
                    let stops = self.private_stops(log, &item.other);
                    if stops.iter().all(|s| s.own) {
                        continue; // they never signed in yet
                    }
                    let heads = self.store().membership().heads();
                    if heads.len() > MAX_HEADS {
                        continue; // the server ties them together
                    }
                    let mut to: Vec<PublicKey> = stops.iter().map(|s| s.device).collect();
                    to.push(self.profile.device.public());
                    let talk = conversation(&community, &[me, item.other], None);
                    let counter = key(b"n/", &talk.0);
                    let p = &mut self.private;
                    let before = numbers.get(&talk).copied();
                    let number = before.unwrap_or_else(|| number(p.kv.get(&counter))) + 1;
                    numbers.insert(talk, number);
                    let ends = p.ends.get(&talk).into_iter().flatten();
                    let letter = Letter {
                        community,
                        talk,
                        start: None,
                        people: vec![me, item.other],
                        author: me,
                        device: PublicKey([0; 32]),
                        n: number,
                        parents: ends.take(MAX_PARENTS).copied().collect(),
                        heads,
                        devices: devices_hash(&to),
                        ts: item.queued_ms,
                        content: Content::Message {
                            text: item.text.clone(),
                        },
                    };
                    let letter = letter.sign(&self.profile.device);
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
                    ops.push(p.keep(letter, now));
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
        self.private.kv.commit(ops)?;
        self.groups.maybe_kill(Kill::BeforeDrop)
    }

    /// The devices that something for `other` goes to: theirs, and mine but
    /// this one. A device without a key package never signed in; it starts
    /// without earlier messages.
    fn private_stops(&self, log: &KeyLog, other: &IdentityId) -> Vec<Stop> {
        let me = self.identity();
        let view = self.store().membership();
        let mut stops = Vec::new();
        for (who, own) in [(other, false), (&me, true)] {
            for (device, _) in view.devices_of(who) {
                let theirs = |k: &KpRec| k.identity == *who;
                if device != self.profile.device.public()
                    && latest_kp(log, &device).is_some_and(theirs)
                {
                    let taken = None;
                    stops.push(Stop { device, own, taken });
                }
            }
        }
        stops
    }

    /// Letters whose devices were all gone by the time they were handed
    /// over: to the ones that this person has now, if they are still here.
    fn private_astray(&mut self, log: &KeyLog) -> Result<(), CoreError> {
        let me = self.identity();
        for id in std::mem::take(&mut self.private.astray) {
            let letter = self.private.letters.get(&id);
            let (Some(l), Some(post)) = (letter, self.private.posts.get(&id)) else {
                continue;
            };
            let others = l.letter.people.iter().find(|p| **p != me);
            let (other, mut post) = (others.copied().unwrap_or(me), post.clone());
            let theirs = self.private_stops(log, &other).into_iter();
            if self.check_private(&other).is_err() {
                post.failed = Some("They aren't in this community any more.".into());
            } else {
                post.stops.extend(theirs.filter(|s| !s.own));
            }
            if post.failed.is_none() && post.stops.iter().all(|s| s.own) {
                self.private.astray.insert(id); // none is ready yet
                continue;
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
        let tick = self.ticks();
        let next = self.private.next(tick);
        let community = self.store().community();
        for (_, id, device) in next {
            let plain = self.private.signed_bytes(&id).and_then(pad);
            let info = envelope_info(&community, &device);
            // The one signed last is the one its device will open soonest.
            let sealed = plain.zip(latest_kp(log, &device)).and_then(|(plain, kp)| {
                let engine = self.groups.engine();
                engine.seal_to(kp, &info, &plain).ok()
            });
            let Some(sealed) = sealed else {
                let again = tick + NO_FOR;
                self.private.not_before.insert((id, device), again);
                continue;
            };
            let envelope = join(sealed);
            let e = pooch_crypto::hash_blake3(&envelope);
            self.private.flying.insert(e, (id, device, tick));
            let to = device;
            self.send_mail(&MailMsg::Drop { to, envelope });
        }
        Ok(())
    }
}
