//! The app's side of the mailbox: what you wrote and got, kept on this
//! device (`vault.rs`), and the way out and in.
//!
//! None of it is in the entry store that syncs. So nothing here can end up
//! in a list of heads, a statement or an answer to a request: there is no
//! rule to forget.
//!
//! ```text
//! private.kv (owner-only; what has a text in it is encrypted: l o w x q)
//! l/<letter>        [arrived_ms, deleted, seen, bytes]: a letter, yours or
//!                   theirs, as it was signed. Of a deleted one everything
//!                   but what it said stays: the ID, so that it can't come
//!                   back when somebody hands it over once more, and its
//!                   place. `seen`: what it said was here
//! o/<letter>        one of yours as it was signed: you deleted it here, and
//!                   not everybody has it yet
//! w/<letter>        [arrived_ms, day, [head…], root / null, bytes]: one that
//!                   doesn't count, or not yet
//! x/<envelope>      [day, author / null, bytes / null, [head…], root / null,
//!                    arrived_ms, shows]:
//!                   one that couldn't be opened, or that needs a newer
//!                   Pooch: with what that one has to know to judge it. It
//!                   shows if it was signed by somebody, and with a device,
//!                   in the community when it came
//! f/<letter>        [conversation, start / null, [person…], author, device,
//!                    number, arrived_ms]: one that needed a newer Pooch and
//!                   was deleted
//! t/<conversation>  [start, [person…]]: one that you started
//! q/<item:u64be>    [conversation, start / null, [person…], kind,
//!                    about / null, what it says, queued_ms, reason / null]:
//!                   not signed yet
//! p/<letter>        [sent, day, reason / null,
//!                    [[device, whose, [run, receipt, envelope] / null]…],
//!                    [person…], stayed]:
//!                   which devices one of yours is handed over for, who has
//!                   none at the moment that could get it, and whether it
//!                   was given up before anybody else could have it
//! n/<conversation>  the last number used in it
//! c                 the last run of the server that knew every receipt
//! i                 next item (u64 BE)
//! m                 [letters that this device will never get, the server's
//!                    last count of them, how many it said]
//! u                 [how many couldn't be opened, how many were refused,
//!                    how many another device of yours never got]
//! d                 [days counted, the date by the clock]
//! s                 [missed, couldn't be opened, refused, never got]: how
//!                   many of each you have been told
//! z/<conversation>  [[device, its last number]…, [letter…]]: what was missing
//!                   there when you were told. Everything up to that number,
//!                   and those
//! v                 the version of all this
//! ```
//!
//! **Days** are counted as on the server (`shelf.rs`): one has passed if the
//! clock shows a later date and the app ran for 20 hours since the last one,
//! or was started. A wrong clock deletes nothing.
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
//! something can wait, if entries that come later can change that. There is
//! a limit for each device that signs, so that nobody's junk pushes out what
//! somebody else wrote.
//!
//! **Nothing is lost without a word.** [`PrivateView::missing`],
//! [`MemberCore::private_missed`] and [`MemberCore::private_unreadable`]
//! say how much, as far as this device can know.
//!
//! **Who may do what** is as in a channel: only its author changes a
//! message or takes it back, the last change counts, and a deletion can't be
//! undone. Everybody in the conversation can react and answer. Unlike in a
//! channel nobody can delete what others wrote.
//!
//! **Taken back.** What isn't signed yet leaves no trace
//! ([`MemberCore::private_discard`]). What is signed goes to those who don't
//! have it yet without its text, and where the text never was, nothing
//! shows. Only the author's signed deletion does that. A letter that came
//! without its text and without one counts as missing.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap};
use std::path::Path;

use pooch_crypto::{PublicKey, hash_blake3, random_bytes};
use pooch_group::Leaf;
use pooch_group::chain::KeyLog;
use pooch_log::{Letter as Claim, Standing};
use pooch_wire::codec::{Dec, Enc};
use pooch_wire::{EntryId, Hash, IdentityId, WireError};

use super::letter::{
    By, Content, Letter, LetterId, MAX_EMOJI, MAX_HEADS, MAX_LEFT_OUT, MAX_PARENTS, MAX_PEOPLE,
    MAX_TEXT, Place, Signed, Start, Stated, Unread, conversation, envelope_info, join, pad, split,
    unpad,
};
use super::vault::{Op as KvOp, PrivateTrouble, Vault, cant_read};
use super::{EnvelopeId, KEEP_DAYS, MAX_IDS, MailMsg, NotTaken, Receipt, Run, sized};
use crate::Out;
use crate::error::CoreError;
use crate::group::Kill;
use crate::member::{AuthState, CoreEvent, MemberCore};
use crate::outbox::Waiting;

#[cfg(test)]
pub(crate) use super::vault::FILE;

/// Envelopes handed over and not confirmed, at most.
const FLYING: usize = 64;
/// Ticks after which one is handed over again.
const AGAIN: u64 = 100;
/// Ticks until the next try after a full mailbox (a minute).
const FULL_FOR: u64 = 1200;
/// Ticks until the next try after any other no.
const NO_FOR: u64 = 200;
/// Ticks until the next try while the server waits for its own statement.
const SOON_FOR: u64 = 40;
const DAY_MS: u64 = 86_400_000;
/// Ticks that have to pass between two days (20 hours).
const DAY: u64 = 20 * 72_000;
/// For so many days something can still come that has to do with an old
/// letter.
const LONG: u64 = KEEP_DAYS as u64 + 1;
/// Letters that don't count and are kept all the same, at most: altogether,
/// for each device, and for all devices together that aren't their author's
/// as far as this one knows.
const MAX_HELD: usize = 2000;
const HELD_EACH: usize = 200;
const HELD_STRANGE: usize = 50;
/// Letters that are judged in one go.
const JUDGED: usize = 64;
/// Bytes of letters from later versions that are kept for each author.
const NEWER_EACH: usize = 2 << 20;
/// IDs of envelopes that are remembered because they couldn't be read.
const MAX_JUNK: usize = 2000;
/// Ticks until what was overwritten is flushed to the disk (a second).
const TIDY: u64 = 20;
/// Ticks after which a file that can be opened and not read counts as
/// damaged (a minute).
const UNREAD: u64 = 60 * TIDY;

/// For how long it is left alone after so many failures in a row: a second,
/// then longer and longer, at most 16 seconds. Each try reads
/// everything, and a disk that can't read can take seconds to say so.
fn rest(failures: u32) -> u64 {
    TIDY << failures.min(4)
}
/// Why something waits when nobody it is for can get it.
const NO_DEVICE: &str = "they haven't signed in with their device yet";
/// More than this is just "many".
const MANY: u64 = 1000;

/// Where one of your messages stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PrivateState {
    /// On its way. If it has to wait for something, for what.
    Sending(Option<&'static str>),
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
    /// Its author took it back.
    Deleted,
    /// It was deleted on this device only. If it is one of your own, it can
    /// still be taken back for everybody.
    DeletedHere,
    /// It came without what it said, and its author didn't take it back.
    NoText,
    /// It was written with a newer version of Pooch, and this one can't show
    /// it. It stays, and a newer version will.
    NeedsNewer,
}

/// What deleting a message only on this device means for the others.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Forgotten {
    /// Nobody has it, and nobody gets it: it is never sent. Your own other
    /// devices let go of it too.
    NeverSent,
    /// It is out, or may be, and not everybody has it yet, or a change to it
    /// is. They may still get it. It can be taken back for everybody, now or
    /// later.
    OnItsWay {
        /// False: only your own other devices don't have it yet.
        to_others: bool,
    },
    /// It is gone here. Whoever has it keeps it.
    OnlyHere,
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
    /// There is something with it that this version doesn't know.
    pub more: bool,
    /// Its author changed it.
    pub edited: bool,
    /// Which message it answers.
    pub reply_to: Option<LetterId>,
    /// Who reacts to it, by emoji.
    pub reactions: BTreeMap<String, BTreeSet<IdentityId>>,
    /// Its author had seen a letter that isn't here.
    pub after_missing: bool,
    /// Its device signed two different letters with one number: it told
    /// different people, or devices, different things. Or its files were
    /// damaged and it doesn't know any more which numbers it has used. So
    /// don't say that somebody is dishonest.
    pub twice: bool,
    /// The server told its author something else than this device, about the
    /// time when somebody was put out. One of the two, the server or the
    /// author's app, isn't honest.
    pub told_otherwise: bool,
    /// Devices of people here that it wasn't written to, because they had
    /// never signed in.
    /// Twelve at most.
    pub left_out: Vec<PublicKey>,
    /// How many they are altogether.
    pub left_out_all: u64,
    /// `None` for one that this device didn't write.
    pub state: Option<PrivateState>,
    /// Something that this device wrote about it isn't with everybody yet:
    /// an edit, a reaction, or that it was taken back. The one that is
    /// furthest from it. `None`: nothing is waiting.
    pub change: Option<PrivateState>,
}

/// A message of yours that isn't signed yet.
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
    /// Those of them who aren't in the community any more. They get nothing.
    /// If they come back, it goes on here.
    pub gone: Vec<IdentityId>,
    /// Those who have no device that can get anything: they have to sign in
    /// first, for example after they used their recovery code.
    pub not_yet: Vec<IdentityId>,
    /// In order: every message after those its author had seen.
    pub messages: Vec<PrivateMessage>,
    /// There are more before these.
    pub earlier: bool,
    /// Not signed yet, oldest first.
    pub unsent: Vec<Unsent>,
    /// At least so many letters exist that never came here, because others
    /// follow them, or that came without what they said. 1000 stands for
    /// "many". Not those that you were told already
    /// ([`MemberCore::private_noticed`]).
    pub missing: u64,
}

/// Which part of a conversation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Page {
    /// At most so many messages.
    pub most: usize,
    /// Those before this one. `None`: the newest.
    pub before: Option<LetterId>,
}

impl Page {
    /// The newest `most`.
    pub fn newest(most: usize) -> Page {
        let before = None;
        Page { most, before }
    }

    /// The last `most` before `id`.
    pub fn before(id: LetterId, most: usize) -> Page {
        let before = Some(id);
        Page { most, before }
    }
}

/// Why nobody can write in a conversation now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CantWrite {
    /// You aren't in this community any more.
    YouAreOut,
    /// Nobody else in it is.
    NobodyLeft,
    /// Private messages don't work with them yet: an agent, or a server.
    NotAPerson,
    /// Those on this device can't be read or written.
    Trouble(PrivateTrouble),
    /// Only a newer version can write in it.
    NeedsNewer,
}

/// A conversation in the list of all.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrivateTalk {
    /// Its ID.
    pub id: Hash,
    /// Everybody in it, you too.
    pub people: Vec<IdentityId>,
    /// When the last message came or was signed, by this device's clock (ms).
    /// `None` if there is none.
    pub last: Option<u64>,
}

/// What came and can't be shown in any conversation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Unreadable {
    /// So many couldn't be opened, or made no sense.
    pub unopened: u64,
    /// So many need a newer Pooch, and don't even say where they belong. They
    /// are kept for it.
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
    /// What it said was here before that.
    seen: bool,
}

impl Kept {
    fn letter(&self) -> &Letter {
        self.signed.letter()
    }

    /// `back`: its author took it back.
    fn shown(&self, back: bool) -> Shown {
        match &self.letter().content {
            _ if self.deleted && back => Shown::Deleted,
            _ if self.deleted => Shown::DeletedHere,
            _ if self.signed.is_bare() => Shown::NoText,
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
        let any = self.signed.strip();
        self.deleted = true;
        self.seen |= any;
        any
    }

    /// Whether there is nothing to say about it: it was taken back before
    /// this device had it, or an app that doesn't know it needn't mention it.
    fn is_silent(&self) -> bool {
        let l = self.letter();
        let unknown = matches!(l.content, Content::Unknown { .. });
        (self.deleted && !self.seen) || (unknown && l.quiet)
    }

    fn encode(&self) -> Vec<u8> {
        let mut e = Enc::new();
        let bytes = self.signed.bytes();
        e.array(4)
            .u64(self.arrived)
            .bool(self.deleted)
            .bool(self.seen)
            .bytes(&bytes);
        e.into_bytes()
    }

    fn decode(b: &[u8]) -> Result<Kept, WireError> {
        let mut d = Dec::new(b);
        d.array_of(4)?;
        Ok(Kept {
            arrived: d.u64()?,
            deleted: d.bool()?,
            seen: d.bool()?,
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
    /// The day it came, as this app counts them.
    day: u64,
    /// The heads of the membership log here when it came.
    had: Vec<EntryId>,
    /// Where its way leads to.
    root: Option<Hash>,
    /// What came of it when it was last judged.
    standing: Option<Standing>,
}

impl Held {
    fn encode(&self) -> Vec<u8> {
        let mut e = Enc::new();
        e.array(5)
            .u64(self.arrived)
            .u64(self.day)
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
        d.array_of(5)?;
        Ok(Held {
            arrived: d.u64()?,
            day: d.u64()?,
            had: d.list(|d| d.hash())?,
            root: d.opt(|d| d.hash())?,
            letter: restored(d.bytes()?)?,
            standing: None,
        })
    }
}

/// An envelope that couldn't be read.
#[derive(Clone, Debug)]
struct Junk {
    day: u64,
    /// Whose letter from a later version it is, and how long that is.
    newer: Option<(IdentityId, usize)>,
    /// The conversation in which it shows, and which letter it is.
    place: Option<(Hash, LetterId)>,
    /// What is kept with it (tests).
    #[cfg(test)]
    proof: (bool, Vec<EntryId>),
}

/// A letter from a later version, and what it will be judged by: both can't
/// be found out again later.
struct Newer<'a> {
    by: By,
    arrived: u64,
    bytes: &'a [u8],
    had: &'a [EntryId],
    root: Option<Hash>,
    /// Whether it shows in its conversation.
    shows: bool,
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
    /// Letters from a later version.
    newer: BTreeMap<LetterId, Later>,
}

/// A letter from a later version, in its conversation.
#[derive(Clone, Debug)]
struct Later {
    author: IdentityId,
    device: PublicKey,
    n: u64,
    arrived: u64,
    /// It was deleted here, or its author took it back.
    gone: bool,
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
    day: u64,
    failed: Option<String>,
    stops: Vec<Stop>,
    /// People it is for who have no device on the list and should have: it
    /// was put out, or they hadn't signed in yet.
    lost: Vec<IdentityId>,
    /// It was given up, and nobody else can have it.
    stayed: bool,
}

/// Which copy of which letter.
type For = (LetterId, PublicKey);

/// What the server brought: where its way leads to, and the envelope.
type Came = BTreeMap<EnvelopeId, (Option<Hash>, Vec<u8>)>;

/// The private messages of a member profile.
pub struct Private {
    kv: Vault,
    me: IdentityId,
    letters: BTreeMap<LetterId, Kept>,
    talks: BTreeMap<Hash, Talk>,
    /// Every letter that another one follows.
    followed: BTreeSet<LetterId>,
    /// Yours that you deleted here and that others don't have yet.
    whole: BTreeMap<LetterId, Signed>,
    held: BTreeMap<LetterId, Held>,
    /// Those of them to be judged.
    judge: BTreeSet<LetterId>,
    /// What the community looked like when they were last looked through.
    judged: (usize, Vec<Hash>),
    /// So many judgements were made (tests).
    #[cfg(test)]
    pub(crate) judgements: usize,
    /// The files can't be opened (tests).
    #[cfg(test)]
    locked_out: bool,
    junk: BTreeMap<EnvelopeId, Junk>,
    /// Records that can't be read, counted at each start.
    damaged: u64,
    /// What you have been told ([`MemberCore::private_noticed`]).
    noticed: [u64; 4],
    unopened: u64,
    refused: u64,
    undelivered: u64,
    /// Say so at the end of this step ([`CoreEvent::PrivateChanged`]).
    changed: bool,
    /// Days counted, the date by the clock at the last one, and when that
    /// was in this run.
    day: u64,
    date: u64,
    day_at: Option<u64>,
    items: BTreeMap<u64, Item>,
    /// Those that nobody has a device for yet.
    no_device: BTreeSet<u64>,
    next_item: u64,
    posts: BTreeMap<LetterId, Post>,
    missed: u64,
    /// The last count of them, and how many of it are in `missed`.
    tally: (Hash, u64),
    /// What the server has to get yet.
    todo: BTreeSet<For>,
    /// Which copy for a device of mine an envelope that the server has is.
    copies: BTreeMap<EnvelopeId, For>,
    /// Letters of this device that somebody else may have, whatever the
    /// server says now: it took one once, or never answered. After a start
    /// that is every one.
    out: BTreeSet<LetterId>,
    /// Letters for somebody whose devices on the list are all gone.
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
    /// The files can't be opened: when it is tried again.
    try_at: Option<u64>,
    /// A write failed, and the files could be opened again. They are left
    /// alone until then, unless somebody writes something: the number of
    /// the last transaction was this.
    resting: Option<(u64, u64)>,
    /// So often in a row something went wrong with the files.
    failures: u32,
    /// Since when they can be opened and not read.
    unread_since: Option<u64>,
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

/// How many couldn't be opened, were refused, and weren't delivered.
/// How many days it has counted, and the date of the last.
fn read_day(b: Option<&[u8]>) -> (u64, u64) {
    let mut d = Dec::new(b.unwrap_or_default());
    let mut read = || {
        d.array_of(2)?;
        Ok::<_, WireError>((d.u64()?, d.u64()?))
    };
    read().unwrap_or_default()
}

/// How many losses you were told of, by kind.
fn read_told(b: Option<&[u8]>) -> [u64; 4] {
    let mut d = Dec::new(b.unwrap_or_default());
    let mut read = || {
        d.array_of(4)?;
        Ok::<_, WireError>([d.u64()?, d.u64()?, d.u64()?, d.u64()?])
    };
    read().unwrap_or_default()
}

fn write_told(all: [u64; 4]) -> Vec<u8> {
    let mut e = Enc::new();
    e.array(4);
    all.into_iter().for_each(|n| drop(e.u64(n)));
    e.into_bytes()
}

fn read_counts(b: Option<&[u8]>) -> (u64, u64, u64) {
    let mut d = Dec::new(b.unwrap_or_default());
    let mut read = || {
        d.array_of(3)?;
        Ok::<_, WireError>((d.u64()?, d.u64()?, d.u64()?))
    };
    read().unwrap_or_default()
}

fn write_counts(all: (u64, u64, u64)) -> Vec<u8> {
    let mut e = Enc::new();
    e.array(3).u64(all.0).u64(all.1).u64(all.2);
    e.into_bytes()
}

fn write_people(e: &mut Enc, all: &[IdentityId]) {
    e.list(all, |e, p| {
        e.hash(p);
    });
}

impl Item {
    fn encode(&self) -> Vec<u8> {
        let mut e = Enc::new();
        e.array(8).hash(&self.talk);
        e.opt(&self.start, |e, s| s.write(e));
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
            start: d.opt(Start::read)?,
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
        e.array(6).bool(self.sent).u64(self.day);
        e.opt(&self.failed, |e, r| {
            e.str(r);
        });
        e.list(&self.stops, |e, s| {
            e.array(3).key(&s.device).hash(&s.whose);
            e.opt(&s.taken, |e, t| {
                e.array(3).bytes(&t.run).bytes(&t.receipt).hash(&t.envelope);
            });
        });
        write_people(&mut e, &self.lost);
        e.bool(self.stayed);
        e.into_bytes()
    }

    fn decode(b: &[u8]) -> Result<Post, WireError> {
        let mut d = Dec::new(b);
        d.array_of(6)?;
        Ok(Post {
            sent: d.bool()?,
            day: d.u64()?,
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
            lost: d.list(|d| d.hash())?,
            stayed: d.bool()?,
        })
    }

    /// For a letter of which nobody can tell any more who has it. It can be
    /// handed over again: who has it knows it.
    fn forgotten(day: u64) -> Post {
        Post {
            sent: false,
            day,
            failed: Some("This device can't tell any more whether it went out.".into()),
            stops: Vec::new(),
            lost: Vec::new(),
            stayed: false,
        }
    }

    fn only_mine(&self, me: &IdentityId) -> bool {
        self.stops.iter().all(|s| s.whose == *me)
    }

    /// Takes `device` off the list. Somebody else who has no other on it
    /// needs a new one.
    fn without(&mut self, device: &PublicKey, me: &IdentityId) {
        let all = self.stops.iter().filter(|s| s.device == *device);
        let whose: Vec<IdentityId> = all.map(|s| s.whose).collect();
        self.stops.retain(|s| s.device != *device);
        for who in whose.into_iter().filter(|w| w != me) {
            if !self.stops.iter().any(|s| s.whose == who) && !self.lost.contains(&who) {
                self.lost.push(who);
            }
        }
    }

    /// Whether this app has to hand it over yet, or may have to again.
    fn is_open(&self, me: &IdentityId) -> bool {
        let mut stops = self.stops.iter();
        let waits = !self.sent
            || !self.lost.is_empty()
            || stops.any(|s| s.taken.is_none() || s.whose == *me);
        waits && self.failed.is_none()
    }
}

/// A record whose key is gone or that was changed.
const GONE: WireError = WireError::Shape(String::new());

impl Private {
    /// Opens (or creates) them in a profile folder. If that can't be done,
    /// they are closed, and everything else in the app works.
    pub(crate) fn open(dir: &Path, me: IdentityId) -> Private {
        Private::read(Vault::open(dir), me).unwrap_or_else(|e| {
            let since = cant_read(&e).then_some(0);
            let why = match e {
                CoreError::Private(why) => why,
                _ => PrivateTrouble::Disk,
            };
            let mut p = Private::empty(Vault::closed(Some(why)), me);
            p.unread_since = since;
            p
        })
    }

    fn empty(kv: Vault, me: IdentityId) -> Private {
        Private {
            me,
            letters: BTreeMap::new(),
            talks: BTreeMap::new(),
            followed: BTreeSet::new(),
            whole: BTreeMap::new(),
            held: BTreeMap::new(),
            judge: BTreeSet::new(),
            judged: (0, Vec::new()),
            #[cfg(test)]
            judgements: 0,
            #[cfg(test)]
            locked_out: false,
            junk: BTreeMap::new(),
            damaged: 0,
            noticed: [0; 4],
            unopened: 0,
            refused: 0,
            undelivered: 0,
            changed: false,
            day: 0,
            date: 0,
            day_at: None,
            items: BTreeMap::new(),
            no_device: BTreeSet::new(),
            next_item: 1,
            posts: BTreeMap::new(),
            missed: 0,
            tally: (Hash::ZERO, 0),
            todo: BTreeSet::new(),
            copies: BTreeMap::new(),
            out: BTreeSet::new(),
            astray: BTreeSet::new(),
            checked: None,
            run: None,
            asked: None,
            unchecked: BTreeMap::new(),
            check_at: None,
            flying: BTreeMap::new(),
            not_before: BTreeMap::new(),
            full: BTreeMap::new(),
            heard: Vec::new(),
            came: Came::new(),
            try_at: None,
            resting: None,
            failures: 0,
            unread_since: None,
            kv,
        }
    }

    /// A record that makes no sense is left alone and counted, and the
    /// others are there.
    fn read(kv: Result<Vault, CoreError>, me: IdentityId) -> Result<Private, CoreError> {
        let mut p = Private::empty(kv?, me);
        p.next_item = number(p.kv.get(b"i")).max(1);
        p.checked = p.kv.get(b"c").and_then(|b| Run::try_from(b).ok());
        if let Some(b) = p.kv.get(b"m") {
            let mut d = Dec::new(b);
            let mut read = || {
                d.array_of(3)?;
                Ok::<_, WireError>((d.u64()?, (d.hash()?, d.u64()?)))
            };
            (p.missed, p.tally) = read().unwrap_or_default();
        }
        (p.unopened, p.refused, p.undelivered) = read_counts(p.kv.get(b"u"));
        (p.day, p.date) = read_day(p.kv.get(b"d"));
        p.noticed = read_told(p.kv.get(b"s"));
        let id = |k: &[u8]| Hash::from_slice(&k[2..]).unwrap_or(Hash::ZERO);
        let mut damaged = 0;
        for (k, v) in p.kv.scan(b"t/") {
            let mut d = Dec::new(v);
            let mut read = || {
                d.array_of(2)?;
                Ok::<_, WireError>((d.opt(Start::read)?, d.list(|d| d.hash())?))
            };
            if let Ok((start, people)) = read() {
                let t = p.talks.entry(id(k)).or_default();
                (t.start, t.people) = (start, people);
            }
        }
        for (k, v) in p.kv.scan(b"f/") {
            let mut d = Dec::new(v);
            let mut read = || {
                d.array_of(7)?;
                let talk = d.hash()?;
                let (start, people) = (d.opt(Start::read)?, d.list(|d| d.hash())?);
                let later = Later {
                    author: d.hash()?,
                    device: d.key()?,
                    n: d.u64()?,
                    arrived: d.u64()?,
                    gone: true,
                };
                Ok::<_, WireError>((talk, start, people, later))
            };
            if let Ok((talk, start, people, later)) = read() {
                let t = p.talks.entry(talk).or_default();
                (t.start, t.people) = (start, people);
                t.newer.insert(id(k), later);
            }
        }
        let mut letters = Vec::new();
        for (k, v) in p.kv.texts(b"l/")? {
            let k = &k[..];
            match v.ok_or(GONE).and_then(|v| Kept::decode(&v)) {
                Ok(kept) => letters.push((id(k), kept)),
                Err(_) => damaged += 1,
            }
        }
        for (k, v) in p.kv.texts(b"o/")? {
            let k = &k[..];
            match v.ok_or(GONE).and_then(|v| restored(&v)) {
                Ok(s) => {
                    p.whole.insert(id(k), s);
                }
                Err(_) => damaged += 1,
            }
        }
        for (k, v) in p.kv.texts(b"w/")? {
            let k = &k[..];
            match v.ok_or(GONE).and_then(|v| Held::decode(&v)) {
                Ok(h) => {
                    p.judge.insert(id(k));
                    p.held.insert(id(k), h);
                }
                Err(_) => damaged += 1,
            }
        }
        for (k, v) in p.kv.texts(b"x/")? {
            let (k, v) = (&k[..], v.unwrap_or_default());
            let mut d = Dec::new(&v);
            let mut read = || {
                d.array_of(7)?;
                let (day, by) = (d.u64()?, d.opt(|d| d.hash())?);
                let bytes = d.opt(|d| d.bytes())?;
                let _proof = (d.list(|d| d.hash())?, d.opt(|d| d.hash())?);
                let (arrived, shows) = (d.u64()?, d.bool()?);
                let place = bytes.filter(|_| shows).and_then(Signed::place_of);
                Ok::<_, WireError>(Junk {
                    day,
                    newer: by.zip(bytes.map(<[u8]>::len)),
                    place: place.and_then(|(by, place)| p.know_newer(&by, place, arrived)),
                    #[cfg(test)]
                    proof: (_proof.1.is_some(), _proof.0),
                })
            };
            match read() {
                Ok(j) => {
                    p.junk.insert(id(k), j);
                }
                Err(_) => damaged += 1,
            }
        }
        for (k, v) in p.kv.texts(b"q/")? {
            let k = &k[..];
            match v.ok_or(GONE).and_then(|v| Item::decode(&v)) {
                Ok(item) => {
                    p.items.insert(number(Some(&k[2..])), item);
                }
                Err(_) => damaged += 1,
            }
        }
        let posts = p.kv.scan(b"p/");
        let posts: Vec<_> = posts.map(|(k, v)| (id(k), Post::decode(v))).collect();
        for (id, l) in letters {
            p.know(id, l);
        }
        for (id, post) in posts {
            let post = post.unwrap_or_else(|_| {
                damaged += 1;
                Post::forgotten(p.day)
            });
            p.look_astray(&id, &post);
            let stayed = post.stayed && post.failed.is_some();
            p.put_post(id, post);
            if !stayed {
                p.out.insert(id);
            }
        }
        // What isn't signed yet can be all there is in a conversation.
        for i in p.items.values() {
            let t = p.talks.entry(i.talk).or_default();
            (t.start, t.people) = (i.start, i.people.clone());
        }
        let last = p.items.keys().next_back();
        p.next_item = p.next_item.max(last.map_or(0, |n| n + 1));
        p.damaged = damaged;
        // A text that couldn't be read when you were told can be fine now.
        p.noticed[1] = p.noticed[1].min(p.losses()[1]);
        Ok(p)
    }

    /// Shows a letter of a later version where it belongs, if this person is
    /// in that conversation. Returns where that is.
    fn know_newer(&mut self, by: &By, place: Place, arrived: u64) -> Option<(Hash, LetterId)> {
        if !place.people.contains(&self.me) {
            return None;
        }
        let talk = self.talks.entry(place.talk).or_default();
        (talk.start, talk.people) = (place.start, place.people);
        let later = Later {
            author: by.author,
            device: by.device,
            n: place.n,
            arrived,
            gone: false,
        };
        talk.newer.entry(place.id).or_insert(later);
        Some((place.talk, place.id))
    }

    /// Whether a letter of a later version is here already, or was.
    fn has_newer(&self, talk: &Hash, id: &LetterId) -> bool {
        let t = self.talks.get(talk);
        t.is_some_and(|t| t.newer.contains_key(id))
    }

    /// Lets go of a letter of a later version. Its number and its ID stay:
    /// nothing is missing there, and it doesn't come back. True if it was
    /// here.
    fn forget_newer(&mut self, talk: &Hash, id: &LetterId, ops: &mut Vec<KvOp>) -> bool {
        let Some(t) = self.talks.get_mut(talk) else {
            return false;
        };
        let Some(l) = t.newer.get_mut(id).filter(|l| !l.gone) else {
            return false;
        };
        l.gone = true;
        let mut e = Enc::new();
        e.array(7).hash(talk).opt(&t.start, |e, s| s.write(e));
        write_people(&mut e, &t.people);
        e.hash(&l.author).key(&l.device).u64(l.n).u64(l.arrived);
        ops.push(KvOp::Put(key(b"f/", &id.0), e.into_bytes()));
        self.junk.retain(|envelope, j| {
            let it = j.place == Some((*talk, *id));
            if it {
                ops.push(KvOp::Delete(key(b"x/", &envelope.0)));
            }
            !it
        });
        true
    }

    /// The same if its author took it back.
    fn newer_taken_back(&mut self, talk: &Hash, id: &LetterId, ops: &mut Vec<KvOp>) -> bool {
        let t = self.talks.get(talk);
        let back = t.is_some_and(|t| {
            let by = t.newer.get(id).zip(t.gone.get(id));
            by.is_some_and(|(l, by)| by.contains(&l.author))
        });
        back && self.forget_newer(talk, id, ops)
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

    /// Whether the author of `l` took it back, or took back what it changes.
    fn is_taken_back(&self, id: &LetterId, l: &Letter) -> bool {
        let talk = self.talks.get(&l.talk);
        let by = said_by(id, l).and_then(|of| talk?.gone.get(of));
        by.is_some_and(|by| by.contains(&l.author))
    }

    /// The same, or that was deleted here.
    fn is_gone(&self, id: &LetterId, l: &Letter) -> bool {
        let of = said_by(id, l).and_then(|of| self.letters.get(of));
        of.is_some_and(|k| k.deleted) || self.is_taken_back(id, l)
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
            seen: false,
        };
        let any = gone && k.strip();
        k.seen = false; // not before it was gone
        ops.push(KvOp::Put(key(b"l/", &id.0), k.encode()));
        let (talk, content) = (k.letter().talk, k.letter().content.clone());
        self.know(id, k);
        match content {
            Content::Delete { target } => {
                self.reopen(&target, ops);
                let newer = self.newer_taken_back(&talk, &target, ops);
                self.strip(&talk, &target, ops) || newer || any
            }
            _ => any,
        }
    }

    /// Lets go of what a letter said, and of every change to it, if its
    /// author took it back or it was deleted here. What isn't with everybody
    /// yet goes there bare.
    fn strip(&mut self, talk: &Hash, target: &LetterId, ops: &mut Vec<KvOp>) -> bool {
        // The target itself may not be here yet.
        let all = self.talks.get(talk);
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
            let l = self.letters.get(&id).map(Kept::letter);
            let everywhere = l.is_some_and(|l| self.is_taken_back(&id, l));
            if everywhere && self.whole.remove(&id).is_some() {
                ops.push(KvOp::Delete(key(b"o/", &id.0)));
                any = true;
            }
            if let Some(k) = self.letters.get_mut(&id) {
                any |= k.strip();
                ops.push(KvOp::Put(key(b"l/", &id.0), k.encode()));
            }
        }
        any
    }

    fn shown(&self, id: &LetterId, k: &Kept) -> Shown {
        k.shown(self.is_taken_back(id, k.letter()))
    }

    /// Every letter with something of what `target` says: itself, and what
    /// changed it.
    fn says(&self, target: &LetterId) -> impl Iterator<Item = (&LetterId, &Kept)> {
        let all = self.letters.iter();
        all.filter(move |(id, k)| said_by(id, k.letter()) == Some(target) && !k.signed.is_bare())
    }

    /// Whether `device` is one of somebody else's that this letter is for.
    fn is_for_others(&self, id: &LetterId, device: &PublicKey) -> bool {
        let mut stops = self.posts.get(id).into_iter().flat_map(|p| &p.stops);
        stops.any(|s| s.device == *device && s.whose != self.me)
    }

    /// Whether nobody else can have it: it was handed over for none of their
    /// devices, or the server said no each time.
    fn stayed_here(&self, id: &LetterId) -> bool {
        let mut flying = self.flying.values();
        self.posts.get(id).is_some_and(|p| !p.sent)
            && !self.out.contains(id)
            && !flying.any(|(l, d, _)| l == id && self.is_for_others(id, d))
    }

    /// What deleting `id` here would mean for the others.
    fn would_forget(&self, id: &LetterId) -> Forgotten {
        let all = || self.says(id).map(|(of, _)| of);
        if all().next().is_some() && all().all(|of| self.stayed_here(of)) {
            return Forgotten::NeverSent;
        }
        // A change that isn't signed yet will go out, and nobody can tell
        // any more whether somebody has what was given up.
        let mut items = self.items.values();
        let edited = items.any(|i| {
            i.failed.is_none() && matches!(&i.content, Content::Edit { target, .. } if target == id)
        });
        let unsure = |of: &LetterId| {
            let given_up = |p: &Post| !p.sent && p.failed.is_some();
            self.posts.get(of).is_some_and(given_up)
        };
        if edited || all().any(unsure) {
            return Forgotten::OnItsWay { to_others: true };
        }
        let post = |id| self.posts.get(id).filter(|p| p.is_open(&self.me));
        if !all().any(|of| post(of).is_some()) {
            return Forgotten::OnlyHere;
        }
        let waits = |s: &Stop| s.taken.is_none() && s.whose != self.me;
        let mut open = self.says(id).filter_map(|(of, _)| post(of));
        Forgotten::OnItsWay {
            to_others: open.any(|p| !p.sent || p.stops.iter().any(waits)),
        }
    }

    /// Throws away what isn't signed yet and has to do with `target`.
    fn drop_items(&mut self, target: &LetterId, ops: &mut Vec<KvOp>) -> bool {
        let before = self.items.len();
        self.items.retain(|n, i| {
            let about = match &i.content {
                Content::Edit { target, .. } | Content::React { target, .. } => Some(target),
                _ => None,
            };
            if about == Some(target) {
                ops.push(KvOp::Delete(key(b"q/", &n.to_be_bytes())));
            }
            about != Some(target)
        });
        self.items.len() < before
    }

    /// Whether `i` takes back something that is never sent. Nobody has to
    /// know of it, and nobody may throw it away: the others would miss
    /// something then.
    fn belongs_to_nothing(&self, i: &Item) -> bool {
        let Content::Delete { target } = &i.content else {
            return false;
        };
        self.letters.get(target).is_some_and(Kept::is_silent)
    }

    fn queue(&mut self, item: Item, ops: &mut Vec<KvOp>) -> u64 {
        let n = self.next_item;
        self.next_item += 1;
        ops.push(KvOp::Put(b"i".to_vec(), (n + 1).to_be_bytes().to_vec()));
        ops.push(KvOp::Put(key(b"q/", &n.to_be_bytes()), item.encode()));
        self.items.insert(n, item);
        n
    }

    /// One that wasn't sent is tried again.
    fn try_item(&mut self, n: u64, now: u64, ops: &mut Vec<KvOp>) {
        if let Some(i) = self.items.get_mut(&n).filter(|i| i.failed.is_some()) {
            (i.failed, i.queued_ms) = (None, now);
            ops.push(KvOp::Put(key(b"q/", &n.to_be_bytes()), i.encode()));
        }
    }

    /// Keeps one of yours for those who don't have it yet.
    fn keep_whole(&mut self, id: LetterId, signed: Signed, ops: &mut Vec<KvOp>) {
        ops.push(KvOp::Put(key(b"o/", &id.0), signed.bytes()));
        self.whole.insert(id, signed);
    }

    /// Lets go of the text of what was deleted here once everybody has it.
    /// True if there was any.
    fn everybody_has(&mut self, ops: &mut Vec<KvOp>) -> bool {
        let (me, posts) = (self.me, &self.posts);
        let before = self.whole.len();
        self.whole.retain(|id, _| {
            let open = posts.get(id).is_some_and(|p| p.is_open(&me));
            if !open {
                ops.push(KvOp::Delete(key(b"o/", &id.0)));
            }
            open
        });
        self.whole.len() < before
    }

    /// Counts the days. Once per tick.
    fn day_passes(&mut self, tick: u64, now: u64) -> Result<(), CoreError> {
        let date = now / DAY_MS;
        if date == self.date || self.day_at.is_some_and(|t| tick < t + DAY) {
            return Ok(());
        }
        if date > self.date && self.date > 0 {
            self.day += 1;
        }
        (self.date, self.day_at) = (date, Some(tick));
        let mut e = Enc::new();
        e.array(2).u64(self.day).u64(self.date);
        let mut ops = vec![KvOp::Put(b"d".to_vec(), e.into_bytes())];
        let today = self.day;
        let late = |day: u64| today > day.saturating_add(LONG);
        let old = self.held.iter().filter(|(_, h)| late(h.day));
        let old: Vec<LetterId> = old.map(|(id, _)| *id).collect();
        for id in old {
            self.let_go(&id, &mut ops);
        }
        let old = self.junk.iter().filter(|(_, j)| late(j.day));
        let old: Vec<EnvelopeId> = old.map(|(id, _)| *id).collect();
        for id in old {
            let j = self.junk.remove(&id);
            if let Some(t) = j.as_ref().and_then(|j| self.talks.get_mut(&j.place?.0)) {
                t.newer
                    .retain(|_, l| l.gone || l.arrived + LONG * DAY_MS > now);
            }
            self.unopened += u64::from(j.is_some_and(|j| j.newer.is_some()));
            ops.push(KvOp::Delete(key(b"x/", &id.0)));
        }
        // What was deleted here isn't kept for others for longer either.
        let old = self.whole.keys().filter(|id| {
            let post = self.posts.get(id);
            post.is_none_or(|p| late(p.day))
        });
        let old: Vec<LetterId> = old.copied().collect();
        self.changed |= !old.is_empty();
        for id in &old {
            let stops = self.posts.get(id).into_iter().flat_map(|p| &p.stops);
            self.undelivered += u64::from(stops.into_iter().any(|s| s.whose == self.me));
            self.whole.remove(id);
            self.forget_post(id);
            ops.push(KvOp::Delete(key(b"o/", &id.0)));
            ops.push(KvOp::Delete(key(b"p/", &id.0)));
        }
        // What nobody took in all that time says so. It can be tried again.
        let open = |p: &&Post| !p.sent && p.failed.is_none() && late(p.day);
        let given_up = self.posts.iter().filter(|(_, p)| open(p));
        let given_up: Vec<(LetterId, Post)> = given_up.map(|(id, p)| (*id, p.clone())).collect();
        for (id, mut post) in given_up {
            post.failed = Some(format!("It couldn't be delivered in {KEEP_DAYS} days."));
            post.stayed = self.stayed_here(&id);
            self.changed = true;
            ops.push(self.put_post(id, post));
        }
        ops.push(self.counts());
        self.commit(ops, !old.is_empty())
    }

    /// What says something of `target` and was given up goes out all the
    /// same, now without that: or the others would miss it.
    fn reopen(&mut self, target: &LetterId, ops: &mut Vec<KvOp>) {
        let all: Vec<LetterId> = self.says(target).map(|(id, _)| *id).collect();
        for id in all {
            let failed = self.posts.get(&id).filter(|p| p.failed.is_some());
            if let Some(mut post) = failed.cloned() {
                self.again(&id, &mut post);
                ops.push(self.put_post(id, post));
            }
        }
    }

    /// One that was given up is handed over anew, for the devices that the
    /// others have now.
    fn again(&mut self, id: &LetterId, post: &mut Post) {
        (post.failed, post.stayed, post.day) = (None, false, self.day);
        let me = self.me;
        post.stops.retain(|s| s.whose == me || s.taken.is_some());
        let people = self.letters.get(id).map(|k| &k.letter().people);
        for who in people.into_iter().flatten().filter(|w| **w != me) {
            if !post.stops.iter().any(|s| s.whose == *who) && !post.lost.contains(who) {
                post.lost.push(*who);
            }
        }
        self.look_astray(id, post);
    }

    /// Doesn't keep a letter that doesn't count any longer.
    fn let_go(&mut self, id: &LetterId, ops: &mut Vec<KvOp>) {
        self.changed = true;
        self.judge.remove(id);
        match self.held.remove(id).map(|h| h.standing) {
            Some(Some(Standing::Refused | Standing::Never)) => self.refused += 1,
            Some(_) => self.unopened += 1,
            None => {}
        }
        ops.push(KvOp::Delete(key(b"w/", &id.0)));
    }

    /// If too many are kept that don't count, the oldest go of the device
    /// that has the most. `mine` says whether a letter's device is one of
    /// its author's.
    fn hold_less(&mut self, mine: impl Fn(&Letter) -> bool, ops: &mut Vec<KvOp>) {
        let mut each: BTreeMap<Option<PublicKey>, Vec<(u64, u64, LetterId)>> = BTreeMap::new();
        for (id, h) in &self.held {
            let l = h.letter.letter();
            let of = each.entry(mine(l).then_some(l.device)).or_default();
            of.push((h.day, h.arrived, *id));
        }
        let mut all = self.held.len();
        for (whose, of) in &mut each {
            // The newest first: what is behind goes.
            of.sort_unstable_by_key(|o| Reverse(*o));
            let most = whose.map_or(HELD_STRANGE, |_| HELD_EACH);
            while of.len() > most {
                all -= 1;
                if let Some((_, _, id)) = of.pop() {
                    self.let_go(&id, ops);
                }
            }
        }
        while all > MAX_HELD {
            all -= 1;
            let most = each.values_mut().max_by_key(|of| of.len());
            if let Some((_, _, id)) = most.and_then(Vec::pop) {
                self.let_go(&id, ops);
            }
        }
    }

    /// Writes it down. `gone`: somebody took something back, so nothing of
    /// it can be read on the disk any more when this returns.
    fn commit(&mut self, ops: Vec<KvOp>, gone: bool) -> Result<(), CoreError> {
        self.kv.commit(ops, gone)
    }

    #[cfg(test)]
    pub(crate) fn is_disk_full(&self) -> bool {
        self.kv.disk_full
    }

    /// The disk takes nothing, or does again (tests).
    #[cfg(test)]
    pub(crate) fn disk_fails(&mut self, yes: bool) {
        self.kv.disk_full = yes;
    }

    /// Opening fails, or works again (tests).
    #[cfg(test)]
    pub(crate) fn cant_open(&mut self, yes: bool) {
        self.locked_out = yes;
    }

    /// Nothing from the server waits here (tests).
    #[cfg(test)]
    pub(crate) fn hears_nothing(&self) -> bool {
        self.heard.is_empty()
    }

    #[cfg(test)]
    pub(crate) fn has_letter(&self, id: &LetterId) -> bool {
        self.letters.contains_key(id)
    }

    #[cfg(test)]
    pub(crate) fn is_of_version(&mut self, n: u8) {
        let v = KvOp::Put(b"v".to_vec(), vec![n]);
        assert!(self.kv.commit(vec![v], false).is_ok());
    }

    /// Keeps all of these at once (measurements).
    #[cfg(test)]
    pub(crate) fn take_all(&mut self, all: Vec<Signed>) {
        let mut ops = Vec::new();
        for s in all {
            let at = s.letter().ts;
            self.keep(s, at, &mut ops);
        }
        while !ops.is_empty() {
            let rest = ops.split_off(ops.len().min(5000));
            assert!(
                self.commit(std::mem::replace(&mut ops, rest), false)
                    .is_ok()
            );
        }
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
        assert!(self.kv.commit(vec![junk], false).is_ok());
    }

    /// Whether it is kept although it doesn't count, or not yet (tests).
    #[cfg(test)]
    pub(crate) fn holds(&self, id: &LetterId) -> bool {
        self.held.contains_key(id)
    }

    /// So many days pass (tests).
    #[cfg(test)]
    pub(crate) fn skip_days(&mut self, n: u64) {
        self.day += n;
    }

    /// The next step is another day (tests).
    #[cfg(test)]
    pub(crate) fn day_is_over(&mut self) {
        self.day_at = None;
    }

    /// Of every letter from a newer version: whether there is a proof that
    /// it waited, and the heads that were here when it came (tests).
    #[cfg(test)]
    pub(crate) fn newer_ones(&self) -> Vec<(bool, Vec<EntryId>)> {
        let newer = self.junk.values().filter(|j| j.newer.is_some());
        newer.map(|j| j.proof.clone()).collect()
    }

    /// The letters that came without what they said (tests).
    #[cfg(test)]
    pub(crate) fn without_text(&self) -> Vec<&Letter> {
        let bare = self
            .letters
            .values()
            .filter(|k| k.signed.is_bare() && !k.deleted);
        bare.map(Kept::letter).collect()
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
        self.lose_flights(u64::MAX);
        self.not_before.clear();
        self.full.clear();
        self.heard.clear();
        self.came.clear();
    }

    /// Those handed over before `since` that nobody answered: nobody knows
    /// what became of them.
    fn lose_flights(&mut self, since: u64) {
        let lost = self.flying.values().filter(|(_, _, at)| *at < since);
        let lost = lost.filter(|(id, d, _)| self.is_for_others(id, d));
        let lost: Vec<LetterId> = lost.map(|(id, _, _)| *id).collect();
        self.out.extend(lost);
        self.flying.retain(|_, (_, _, at)| *at >= since);
    }

    /// Something from the server. What can't be kept isn't confirmed, and so
    /// it waits there.
    pub(crate) fn hear(&mut self, m: MailMsg) {
        // (While the disk fails nobody reads it, and it comes again.)
        if self.kv.is_open() && !self.kv.failed() && self.resting.is_none() {
            self.heard.push(m);
        }
    }

    /// What goes on when it starts anew ([`MemberCore::private_start_anew`]),
    /// of all that can still be read. What can't is counted.
    pub(super) fn choose(all: Vec<(Vec<u8>, Vec<u8>)>, lost: u64, device: &PublicKey) -> Vec<KvOp> {
        let mut there: BTreeMap<Vec<u8>, Vec<u8>> = all.into_iter().collect();
        // Where one of yours was handed over makes no sense without it.
        let letters: BTreeSet<Vec<u8>> = there
            .keys()
            .filter_map(|k| Some(k.strip_prefix(b"l/")?.to_vec()))
            .collect();
        there.retain(|k, _| k.strip_prefix(b"p/").is_none_or(|id| letters.contains(id)));
        // A number that you used already isn't used again, as far as can be
        // told from what is here. And of one of yours that is younger than
        // what is kept of each, it was written where it was handed over. If
        // that is lost, it doesn't pass for sent.
        let mut last: BTreeMap<Hash, u64> = BTreeMap::new();
        let all = there.iter().filter_map(|(k, v)| {
            let id = k.strip_prefix(b"l/")?;
            Some((id.to_vec(), Kept::decode(v).ok()?))
        });
        let all: Vec<(Vec<u8>, Kept)> = all.collect();
        let (day, date) = read_day(there.get(&b"d"[..]).map(|v| &v[..]));
        let newest = all.iter().map(|(_, k)| k.arrived).max().unwrap_or(0);
        let now = newest.max(date.saturating_mul(DAY_MS));
        for (id, k) in all.iter().filter(|(_, k)| k.letter().device == *device) {
            let n = last.entry(k.letter().talk).or_default();
            *n = k.letter().n.max(*n);
            let post = there.entry([b"p/", &id[..]].concat());
            if k.arrived.saturating_add(LONG * DAY_MS) > now {
                post.or_insert_with(|| Post::forgotten(day).encode());
            }
        }
        for (talk, n) in last {
            let name = key(b"n/", &talk.0);
            let n = n.max(number(there.get(&name).map(|v| &v[..])));
            there.insert(name, n.to_be_bytes().to_vec());
        }
        let mut said = read_counts(there.get(&b"u"[..]).map(|v| &v[..]));
        // (You may have been told of more than there is now. What is lost
        // today must not pass for that.)
        let mut told = read_told(there.get(&b"s"[..]).map(|v| &v[..]));
        told[1] = told[1].min(said.0);
        there.insert(b"s".to_vec(), write_told(told));
        said.0 += lost;
        there.insert(b"u".to_vec(), write_counts(said));
        there.into_iter().map(|(k, v)| KvOp::Put(k, v)).collect()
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
        if !post.lost.is_empty() && post.failed.is_none() {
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
        out.retain(|id| {
            !t.letters.contains(id) && !older.contains(id) && !t.newer.contains_key(id)
        });
        out
    }

    /// The numbers that are here of each device.
    fn numbers(&self, t: &Talk) -> BTreeMap<PublicKey, BTreeSet<u64>> {
        let mut all: BTreeMap<PublicKey, BTreeSet<u64>> = BTreeMap::new();
        let here = t.letters.iter().filter_map(|id| self.letters.get(id));
        let here = here.map(|k| (k.letter().device, k.letter().n));
        for (device, n) in here.chain(t.newer.values().map(|l| (l.device, l.n))) {
            all.entry(device).or_default().insert(n);
        }
        all
    }

    /// Letters that came without what they said, though nobody deleted them.
    fn bare<'a>(&'a self, t: &'a Talk) -> impl Iterator<Item = &'a LetterId> {
        t.letters.iter().filter(|id| {
            let k = self.letters.get(id);
            k.is_some_and(|k| k.signed.is_bare() && !k.deleted)
        })
    }

    /// How many are missing in a conversation that you haven't been told of
    /// ([`MemberCore::private_noticed`]). `absent`: see [`Private::absent`].
    fn missing(&self, talk: &Hash, t: &Talk, absent: &BTreeSet<LetterId>) -> u64 {
        let (upto, told) = self.told_missing(talk);
        let gaps = self.numbers(t).into_iter().map(|(device, n)| {
            let (Some(first), Some(last)) = (n.first(), n.last()) else {
                return 0;
            };
            // From where on you haven't been told.
            let from = upto
                .get(&device)
                .map_or(*first, |u| u.saturating_add(1).max(*first));
            let here = n.range(from..).count() as u64;
            let all = last.saturating_add(1).saturating_sub(from);
            all.saturating_sub(here)
        });
        let gaps = gaps.fold(0, u64::saturating_add);
        let absent = absent.difference(&told).count() as u64;
        let bare = self.bare(t).filter(|id| !told.contains(id)).count() as u64;
        gaps.max(absent).saturating_add(bare)
    }

    fn told_missing(&self, talk: &Hash) -> (BTreeMap<PublicKey, u64>, BTreeSet<LetterId>) {
        let mut d = Dec::new(self.kv.get(&key(b"z/", &talk.0)).unwrap_or_default());
        let mut read = || {
            d.array_of(2)?;
            let upto = d.list(|d| {
                d.array_of(2)?;
                Ok((d.key()?, d.u64()?))
            })?;
            Ok::<_, WireError>((upto, d.list(|d| d.hash())?))
        };
        let (upto, ids) = read().unwrap_or_default();
        (upto.into_iter().collect(), ids.into_iter().collect())
    }

    /// Everything that is missing there now has been told.
    fn tell_missing(&self, talk: &Hash) -> KvOp {
        let none = Talk::default();
        let t = self.talks.get(talk).unwrap_or(&none);
        let upto: Vec<(PublicKey, u64)> = self
            .numbers(t)
            .into_iter()
            .filter_map(|(d, n)| Some((d, *n.last()?)))
            .collect();
        let ids = self.absent(t).into_iter().chain(self.bare(t).copied());
        let ids: Vec<LetterId> = ids.take(MANY as usize).collect();
        let mut e = Enc::new();
        e.array(2).list(&upto, |e, (d, n)| {
            e.array(2).key(d).u64(*n);
        });
        e.list(&ids, |e, id| {
            e.hash(id);
        });
        KvOp::Put(key(b"z/", &talk.0), e.into_bytes())
    }

    /// What to hand over next: for others first, and in the order of
    /// writing. To a full mailbox only one, from time to time.
    fn next(&self, tick: u64) -> Vec<For> {
        let on_the_way: BTreeSet<For> = self.flying.values().map(|(l, d, _)| (*l, *d)).collect();
        let due = self.todo.iter().filter(|to| {
            // (First the cheap questions: a lot can wait for a laptop.)
            self.full.get(&to.1).is_none_or(|t| tick >= *t)
                && self.not_before.get(to).is_none_or(|t| tick >= *t)
                && !on_the_way.contains(to)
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
        post.lost.is_empty() && !each.is_empty() && each.values().all(|(any, all)| *any && *all)
    }

    /// Something that can't be shown came. Each counts once. `newer`: who
    /// signed it with a later version. It is kept as long as that isn't too
    /// much from one person.
    fn cant_read(&mut self, id: &EnvelopeId, newer: Option<Newer<'_>>) -> Vec<KvOp> {
        if self.junk.contains_key(id) {
            return Vec::new();
        }
        self.changed = true;
        let newer = newer.filter(|l| {
            let theirs = self.junk.values().filter_map(|j| j.newer);
            let theirs = theirs.filter(|(w, _)| *w == l.by.author).map(|(_, n)| n);
            theirs.sum::<usize>() + l.bytes.len() <= NEWER_EACH
        });
        let mut ops = Vec::new();
        if newer.is_none() {
            self.unopened += 1;
            ops.push(self.counts());
        }
        let day = self.day;
        let mut e = Enc::new();
        e.array(7).u64(day);
        e.opt(&newer, |e, l| {
            e.hash(&l.by.author);
        });
        e.opt(&newer, |e, l| {
            e.bytes(l.bytes);
        });
        e.list(newer.as_ref().map_or(&[], |l| l.had), |e, h| {
            e.hash(h);
        });
        e.opt(&newer.as_ref().and_then(|l| l.root), |e, r| {
            e.hash(r);
        });
        e.u64(newer.as_ref().map_or(0, |l| l.arrived));
        e.bool(newer.as_ref().is_some_and(|l| l.shows));
        ops.push(KvOp::Put(key(b"x/", &id.0), e.into_bytes()));
        let place = newer.as_ref().filter(|l| l.shows).and_then(|l| {
            let place = l.by.place.clone()?;
            self.know_newer(&l.by, *place, l.arrived)
        });
        let junk = Junk {
            day,
            place,
            #[cfg(test)]
            proof: newer
                .as_ref()
                .map(|l| (l.root.is_some(), l.had.to_vec()))
                .unwrap_or_default(),
            newer: newer.map(|l| (l.by.author, l.bytes.len())),
        };
        self.junk.insert(*id, junk);
        if let Some((talk, letter)) = place {
            // It was taken back before it came.
            self.newer_taken_back(&talk, &letter, &mut ops);
        }
        let small = || self.junk.iter().filter(|(_, j)| j.newer.is_none());
        if small().count() > MAX_JUNK
            && let Some(old) = small().min_by_key(|(_, j)| j.day).map(|(id, _)| *id)
        {
            self.junk.remove(&old);
            ops.push(KvOp::Delete(key(b"x/", &old.0)));
        }
        ops
    }

    /// How many were lost, by kind, in all.
    fn losses(&self) -> [u64; 4] {
        let refused = self.held.values();
        let refused = refused.filter(|h| h.standing == Some(Standing::Refused));
        let refused = self.refused + refused.count() as u64;
        let unopened = self.unopened + self.damaged;
        [self.missed, unopened, refused, self.undelivered]
    }

    /// Those of them that you haven't been told.
    pub(super) fn news(&self, kind: usize) -> u64 {
        self.losses()[kind].saturating_sub(self.noticed[kind])
    }

    fn counts(&self) -> KvOp {
        let all = (self.unopened, self.refused, self.undelivered);
        KvOp::Put(b"u".to_vec(), write_counts(all))
    }
}

/// Whether this version can have a conversation like that at all. What is
/// written in another one makes no sense to anybody.
fn is_ours(start: Option<&Start>, people: &[IdentityId]) -> bool {
    people.len() <= MAX_PEOPLE && start.is_some() == (people.len() > 2)
}

/// Which letter has to be gone so that nothing is left of `l` either.
fn said_by<'a>(id: &'a LetterId, l: &'a Letter) -> Option<&'a LetterId> {
    match &l.content {
        Content::Edit { target, .. } => Some(target),
        Content::Message { .. } | Content::Unknown { .. } => Some(id),
        _ => None,
    }
}

/// Whether `c` changes the message `id`, or says something about it: it
/// shows beside that, and not as a message.
fn about_it(c: &Content, id: &LetterId) -> bool {
    matches!(
        c,
        Content::Edit { target, .. } | Content::Delete { target } | Content::React { target, .. }
            if target == id
    )
}

/// Notes `state` for `id` if it is further from "sent" than what is there.
fn further(all: &mut BTreeMap<LetterId, PrivateState>, id: &LetterId, state: PrivateState) {
    let far = |s: &PrivateState| match s {
        PrivateState::Sent => 0,
        PrivateState::Sending(_) => 1,
        PrivateState::NotSent(_) => 2,
    };
    let there = all.entry(*id).or_insert(PrivateState::Sent);
    if far(&state) > far(there) {
        *there = state;
    }
}

impl PrivateMessage {
    /// One of which nothing else is known.
    fn new(id: LetterId, author: IdentityId, ts: u64, arrived: u64) -> PrivateMessage {
        PrivateMessage {
            id,
            author,
            ts,
            arrived,
            shown: Shown::NeedsNewer,
            more: false,
            edited: false,
            reply_to: None,
            reactions: BTreeMap::new(),
            after_missing: false,
            twice: false,
            told_otherwise: false,
            left_out: Vec::new(),
            left_out_all: 0,
            state: None,
            change: None,
        }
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
        if !super::switch::is_on() {
            return Err(CoreError::NotAllowed(
                "Private messages don't work yet.".into(),
            ));
        }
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
        self.private_ready()?;
        let me = self.identity();
        let all: BTreeSet<IdentityId> = others.iter().copied().chain([me]).collect();
        if !(3..=MAX_PEOPLE).contains(&all.len()) {
            return Err(CoreError::Cannot(
                format!("A group can have 3 to {MAX_PEOPLE} people."),
                "Use a channel for more.",
            ));
        }
        let random = random_bytes().map_err(|_| CoreError::NoRandomness)?;
        let start = Start { random, from: None };
        let all: Vec<IdentityId> = all.into_iter().collect();
        let talk = conversation(&self.store().community(), &all, Some(&start));
        let mut e = Enc::new();
        e.array(2).opt(&Some(start), |e, s| s.write(e));
        write_people(&mut e, &all);
        let p = &mut self.private;
        let done = p.commit(vec![KvOp::Put(key(b"t/", &talk.0), e.into_bytes())], false);
        self.private_or_back(done)?;
        let t = self.private.talks.entry(talk).or_default();
        (t.start, t.people) = (Some(start), all);
        Ok(talk)
    }

    /// How many frames from the server wait to be read (tests).
    #[doc(hidden)]
    pub fn private_unread(&self) -> usize {
        self.private.heard.len()
    }

    /// Every conversation in which there is something to see, and every group
    /// that you started.
    pub fn private_talks(&self) -> Vec<PrivateTalk> {
        let p = &self.private;
        let said = |id: &LetterId| {
            let k = p.letters.get(id)?;
            let c = &k.letter().content;
            let shows = matches!(c, Content::Message { .. } | Content::Unknown { .. });
            (shows && !k.is_silent()).then_some(k.arrived)
        };
        let mut queued: BTreeMap<Hash, u64> = BTreeMap::new();
        for i in p.items.values().filter(|i| !p.belongs_to_nothing(i)) {
            let last = queued.entry(i.talk).or_default();
            *last = i.queued_ms.max(*last);
        }
        let all = p.talks.iter().filter_map(|(id, t)| {
            let last = t.letters.iter().filter_map(said);
            let newer = t.newer.values().filter(|l| !l.gone).map(|l| l.arrived);
            let last = last.chain(newer).chain(queued.get(id).copied()).max();
            (last.is_some() || t.start.is_some()).then(|| PrivateTalk {
                id: *id,
                people: t.people.clone(),
                last,
            })
        });
        all.collect()
    }

    /// Who is in a conversation and how it started: one that is here, or the
    /// one with another member, which is always there.
    fn talk_of(&self, talk: &Hash) -> Option<(Option<Start>, Vec<IdentityId>)> {
        if let Some(t) = self.private.talks.get(talk) {
            return Some((t.start, t.people.clone()));
        }
        let me = self.identity();
        let state = self.state();
        let mut all = state.members.keys();
        let other = all.find(|p| **p != me && self.private_with(p) == *talk)?;
        let mut both = vec![*other, me];
        both.sort_unstable();
        Some((None, both))
    }

    /// Whether anything can be written in this conversation now. Ask before
    /// somebody types.
    pub fn private_can_write(&self, talk: &Hash) -> Result<(), CantWrite> {
        let me = self.identity();
        if self.ended().is_some() || !self.state().is_member(&me) {
            return Err(CantWrite::YouAreOut);
        }
        if let Some(why) = self.private_trouble() {
            return Err(CantWrite::Trouble(why));
        }
        let (start, people) = self.talk_of(talk).unwrap_or_default();
        if !is_ours(start.as_ref(), &people) {
            return Err(CantWrite::NeedsNewer);
        }
        let others = || people.iter().filter(|p| **p != me);
        if self.is_person(&me) && others().any(|p| self.is_person(p)) {
            return Ok(());
        }
        let here = !self.is_person(&me) || others().any(|p| self.state().is_member(p));
        Err(if here {
            CantWrite::NotAPerson
        } else {
            CantWrite::NobodyLeft
        })
    }

    /// Writes to `other`. Nothing has to be opened first. See
    /// [`MemberCore::private_write`].
    pub fn private_say(&mut self, other: &IdentityId, text: &str) -> Result<u64, CoreError> {
        self.check_private(&[*other])?;
        let talk = self.private_with(other);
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
        self.private_ready()?;
        self.check_content(talk, &content)?;
        let me = self.identity();
        let Some((start, people)) = self.talk_of(talk) else {
            return Err(CoreError::NotFound("That conversation isn't here.".into()));
        };
        if !is_ours(start.as_ref(), &people) {
            return Err(CoreError::Cannot(
                "Writing in this conversation needs a newer version of Pooch.".into(),
                "Update Pooch.",
            ));
        }
        // Taking something back twice is the same as once.
        let mut queued = self.private.items.iter();
        let back = matches!(content, Content::Delete { .. });
        if let Some((n, _)) = queued.find(|(_, i)| back && i.content == content) {
            return Ok(*n);
        }
        // (What you wrote is still on your own devices.)
        if !back && !people.iter().any(|p| *p != me && self.is_person(p)) {
            return Err(CoreError::NotAllowed(
                "Nobody else in it is in this community any more.".into(),
            ));
        }
        let item = Item {
            talk: *talk,
            start,
            people,
            content,
            queued_ms: (self.clock)(),
            failed: None,
        };
        let p = &mut self.private;
        let mut ops = Vec::new();
        let back = match &item.content {
            Content::Delete { target } => Some(*target),
            _ => None,
        };
        let any = back.is_some_and(|target| {
            p.reopen(&target, &mut ops);
            p.drop_items(&target, &mut ops)
        });
        let t = p.talks.entry(*talk).or_default();
        (t.start, t.people) = (item.start, item.people.clone());
        let n = p.queue(item, &mut ops);
        let done = p.commit(ops, any);
        self.private_or_back(done)?;
        match self.run_private() {
            // It is saved. Sending it is tried again in a moment, and nobody
            // should write it a second time.
            Err(CoreError::Store(_) | CoreError::Private(_)) | Ok(()) => Ok(n),
            Err(e) => Err(e),
        }
    }

    /// After a write that failed, what is in memory isn't what is on the
    /// disk. So everything is read back before anything else is done or
    /// said, and the connection counts as new: what was on its way may have
    /// arrived, and what came wasn't confirmed and comes again.
    ///
    /// As long as that can't be read, what is in memory only shows. Nothing
    /// is done with it.
    fn private_or_back<T>(&mut self, done: Result<T, CoreError>) -> Result<T, CoreError> {
        if !self.private.kv.failed() {
            return done;
        }
        let tick = self.ticks();
        let was = &self.private;
        #[cfg(test)]
        let out = was.locked_out;
        #[cfg(not(test))]
        let out = false;
        let disk = CoreError::Private(PrivateTrouble::Disk);
        let back = if out {
            Err(disk)
        } else {
            Private::read(Vault::open(self.profile.dir()), was.me)
        };
        let mut p = match back {
            Ok(p) => p,
            Err(CoreError::Private(why)) if why != PrivateTrouble::Disk => {
                Private::empty(Vault::closed(Some(why)), was.me)
            }
            Err(e) => {
                let p = &mut self.private;
                let since = p.unread_since.unwrap_or(tick);
                p.unread_since = cant_read(&e).then_some(since);
                if !cant_read(&e) || tick < since + UNREAD {
                    p.changed |= p.try_at.is_none();
                    p.try_at = Some(tick + rest(p.failures));
                    p.failures += 1;
                    return done.and(Err(CoreError::Private(PrivateTrouble::Disk)));
                }
                // It won't get better by itself.
                Private::empty(Vault::closed(Some(PrivateTrouble::Damaged)), p.me)
            }
        };
        let was = &self.private;
        p.day_at = was.day_at;
        p.changed = true;
        p.failures = was.failures + 1;
        // (If they couldn't be opened, it has waited already.)
        let waited = was.try_at.is_some();
        if p.kv.is_open() && !waited {
            p.resting = Some((tick + rest(was.failures), p.kv.number()));
        }
        #[cfg(test)]
        {
            p.kv.disk_full = was.kv.disk_full;
        }
        self.private = p;
        if waited && *self.auth() == AuthState::Ready {
            self.collect_private();
        }
        done
    }

    /// Why private messages are closed on this device, if they are. Then
    /// there is nothing to see, or only what was there before, and every
    /// call that changes something fails and says the same.
    pub fn private_trouble(&self) -> Option<PrivateTrouble> {
        let resting = self.private.resting.map(|_| PrivateTrouble::Disk);
        self.private.kv.trouble().or(resting)
    }

    /// Before anything is changed: what is in memory is what is on the disk.
    fn private_ready(&mut self) -> Result<(), CoreError> {
        self.private_or_back(Ok(()))?;
        let why = self.private.kv.trouble();
        why.map_or(Ok(()), |why| Err(CoreError::Private(why)))
    }

    /// The files are damaged ([`PrivateTrouble::Damaged`]), and nobody has
    /// the right ones: puts them aside, in the same folder, and goes on with
    /// what can still be read of them. What can't is counted
    /// ([`MemberCore::private_unreadable`]), and what is missing in a
    /// conversation shows there. Nothing is deleted.
    pub fn private_start_anew(&mut self) -> Result<(), CoreError> {
        if self.private_trouble() != Some(PrivateTrouble::Damaged) {
            return Err(CoreError::NotAllowed(
                "The private messages on this device aren't damaged.".into(),
            ));
        }
        let device = self.profile.device.public();
        let dir = self.profile.dir();
        let new = Vault::start_anew(dir, |all, lost| Private::choose(all, lost, &device))?;
        let mut p = Private::read(Ok(new), self.private.me)?;
        p.changed = true;
        self.private = p;
        if *self.auth() == AuthState::Ready {
            self.collect_private();
        }
        Ok(())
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
            let there = match self.private.shown(target, k) {
                Shown::Deleted => false,
                Shown::DeletedHere => matches!(content, Content::Delete { .. }),
                _ => true,
            };
            shows && there && k.letter().talk == *talk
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
        self.private_ready()?;
        self.unsigned(item)?;
        let now = (self.clock)();
        let p = &mut self.private;
        let mut ops = Vec::new();
        p.try_item(item, now, &mut ops);
        let done = p.commit(ops, false);
        self.private_or_back(done)?;
        self.run_private()
    }

    /// Fails if `item` isn't waiting to be signed any more.
    fn unsigned(&self, item: u64) -> Result<(), CoreError> {
        let p = &self.private;
        match p.items.get(&item) {
            Some(i) if !p.belongs_to_nothing(i) => Ok(()),
            _ => Err(CoreError::NotFound(
                "That message has already gone out. You can still delete it for everybody.".into(),
            )),
        }
    }

    /// Throws away one that isn't signed yet. Nobody ever hears of it. Fails
    /// if it is signed by now ([`CoreEvent::PrivateSigned`]): then it can
    /// only be taken back.
    pub fn private_discard(&mut self, item: u64) -> Result<(), CoreError> {
        self.private_ready()?;
        self.unsigned(item)?;
        let p = &mut self.private;
        p.items.remove(&item);
        let gone = KvOp::Delete(key(b"q/", &item.to_be_bytes()));
        let done = p.commit(vec![gone], true);
        self.private_or_back(done)
    }

    /// The same as [`MemberCore::private_retry`] for one that is signed, and
    /// for what you changed about it or that you took it back
    /// ([`PrivateMessage::change`]).
    pub fn private_retry_letter(&mut self, id: &LetterId) -> Result<(), CoreError> {
        self.private_ready()?;
        let now = (self.clock)();
        let p = &mut self.private;
        let of = |l: &Letter| !matches!(l.content, Content::Message { .. });
        let about = p.letters.iter().filter(|(of_id, k)| {
            let l = k.letter();
            *of_id == id || (of(l) && l.content.target() == Some(id))
        });
        let about: Vec<LetterId> = about.map(|(id, _)| *id).collect();
        let mut ops = Vec::new();
        for id in about {
            let failed = p.posts.get(&id).filter(|p| p.failed.is_some());
            let Some(mut post) = failed.cloned() else {
                continue;
            };
            // What was deleted here is gone; only its deletion goes out.
            let k = p.letters.get(&id);
            if k.is_some_and(|k| k.deleted && !p.is_taken_back(&id, k.letter())) {
                continue;
            }
            p.again(&id, &mut post);
            ops.push(p.put_post(id, post));
        }
        let items = p.items.iter().filter(|(_, i)| about_it(&i.content, id));
        let items: Vec<u64> = items.map(|(n, _)| *n).collect();
        for n in items {
            p.try_item(n, now, &mut ops);
        }
        let done = p.commit(ops, false);
        self.private_or_back(done)?;
        self.run_private()
    }

    /// Throws away what you changed about a message and isn't signed yet.
    /// What is signed goes out.
    pub fn private_drop_change(&mut self, id: &LetterId) -> Result<(), CoreError> {
        self.private_ready()?;
        let p = &mut self.private;
        let items = p.items.iter();
        let items = items.filter(|(_, i)| about_it(&i.content, id) && !p.belongs_to_nothing(i));
        let items: Vec<u64> = items.map(|(n, _)| *n).collect();
        let gone = items.iter().map(|n| {
            p.items.remove(n);
            KvOp::Delete(key(b"q/", &n.to_be_bytes()))
        });
        let ops = gone.collect();
        let done = p.commit(ops, true);
        self.private_or_back(done)
    }

    /// The conversation with `other`.
    pub fn private_view(&self, other: &IdentityId, page: Page) -> PrivateView {
        self.private_view_of(&self.private_with(other), page)
    }

    /// A part of a conversation.
    pub fn private_view_of(&self, talk: &Hash, page: Page) -> PrivateView {
        let p = &self.private;
        let Some((_, people)) = self.talk_of(talk) else {
            return PrivateView::default();
        };
        let none = Talk::default();
        let t = p.talks.get(talk).unwrap_or(&none);
        let ordered = p.in_order(talk);
        let absent = p.absent(t);
        // What is said about messages, the last word last.
        let mut numbers: BTreeMap<PublicKey, BTreeMap<u64, usize>> = BTreeMap::new();
        let mut edits: BTreeMap<(LetterId, IdentityId), (&str, bool)> = BTreeMap::new();
        let mut changes: BTreeMap<LetterId, PrivateState> = BTreeMap::new();
        let mut reacts: BTreeMap<LetterId, BTreeMap<String, BTreeSet<IdentityId>>> =
            BTreeMap::new();
        for l in t.newer.values() {
            *numbers.entry(l.device).or_default().entry(l.n).or_default() += 1;
        }
        for (id, k) in &ordered {
            let l = k.letter();
            let same = numbers.entry(l.device).or_default();
            *same.entry(l.n).or_default() += 1;
            if let Some(target) = l.content.target()
                && about_it(&l.content, target)
                && let Some(state) = self.letter_state(id, l)
            {
                further(&mut changes, target, state);
            }
            match &l.content {
                Content::Edit { .. } if k.signed.is_bare() => {}
                Content::Edit { target, text } => {
                    // What is behind the text stays.
                    let edit = edits.entry((*target, l.author)).or_default();
                    *edit = (text, edit.1 || k.signed.has_more());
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
        let mut unsent = Vec::new();
        for (n, i) in p.items.iter().filter(|(_, i)| i.talk == *talk) {
            let state = match &i.failed {
                Some(why) => PrivateState::NotSent(why.clone()),
                None => PrivateState::Sending(self.private_waits_for(p.no_device.contains(n))),
            };
            match i.content.target() {
                _ if p.belongs_to_nothing(i) => {}
                Some(target) if about_it(&i.content, target) => {
                    further(&mut changes, target, state);
                }
                _ => unsent.push(Unsent {
                    item: *n,
                    content: i.content.clone(),
                    state,
                }),
            }
        }
        let shows = |k: &Kept| {
            let c = &k.letter().content;
            matches!(c, Content::Message { .. } | Content::Unknown { .. }) && !k.is_silent()
        };
        let mut messages = Vec::new();
        for (id, k) in ordered.iter().filter(|(_, k)| shows(k)) {
            let l = k.letter();
            let reply_to = match &l.content {
                Content::Message { reply_to, .. } => *reply_to,
                _ => None,
            };
            let edit = edits.get(&(*id, l.author)).filter(|_| !k.deleted);
            let mut reactions = reacts.remove(id).unwrap_or_default();
            reactions.retain(|_, who| !who.is_empty() && !k.deleted);
            let same = numbers.get(&l.device).and_then(|n| n.get(&l.n));
            let mut message = PrivateMessage::new(*id, l.author, l.ts, k.arrived);
            message.shown = edit.map_or_else(|| p.shown(id, k), |t| Shown::Text(t.0.into()));
            message.more = k.signed.has_more() || edit.is_some_and(|t| t.1);
            message.edited = edit.is_some();
            message.reply_to = reply_to;
            message.reactions = reactions;
            message.after_missing = l.parents.iter().any(|p| absent.contains(p));
            message.twice = same.is_some_and(|n| *n > 1);
            message.told_otherwise = l
                .stated
                .is_some_and(|s| self.store().told_otherwise(&s.device, s.n, &s.id));
            message.left_out.clone_from(&l.left_out);
            message.left_out_all = l.left_out_all;
            message.state = self.letter_state(id, l);
            message.change = changes.remove(id).filter(|s| *s != PrivateState::Sent);
            messages.push(message);
        }
        // Nothing says what these follow: they are where they came in.
        for (id, l) in t.newer.iter().filter(|(_, l)| !l.gone) {
            let at = messages.iter().rposition(|m| m.arrived <= l.arrived);
            let message = PrivateMessage::new(*id, l.author, l.arrived, l.arrived);
            messages.insert(at.map_or(0, |n| n + 1), message);
        }
        let end = page
            .before
            .and_then(|id| messages.iter().position(|m| m.id == id));
        messages.truncate(end.unwrap_or(messages.len()));
        let first = messages.len().saturating_sub(page.most);
        let messages = messages.split_off(first);
        let missing = p.missing(talk, t, &absent);
        let (me, state) = (self.identity(), self.state());
        let others = people.iter().copied().filter(|w| *w != me);
        let (here, gone): (Vec<_>, Vec<_>) = others.partition(|w| state.is_member(w));
        let engine = self.groups.engine();
        let not_yet = here.into_iter().filter(|w| {
            let all = self.store().membership().devices_of(w);
            !all.is_empty()
                && all
                    .iter()
                    .all(|(d, _)| engine.can_receive(d) == Some(false))
        });
        PrivateView {
            not_yet: not_yet.collect(),
            people,
            gone,
            messages,
            earlier: first > 0,
            missing: missing.min(MANY),
            unsent,
        }
    }

    /// You have been told what was lost: what [`MemberCore::private_missed`],
    /// [`MemberCore::private_unreadable`] and
    /// [`MemberCore::private_undelivered`] say now, or, with a conversation,
    /// what is missing there. From now on they say only what came since.
    pub fn private_noticed(&mut self, talk: Option<&Hash>) -> Result<(), CoreError> {
        self.private_ready()?;
        let op = match talk {
            Some(talk) => self.private.tell_missing(talk),
            None => {
                let p = &mut self.private;
                p.noticed = p.losses();
                let mut e = Enc::new();
                e.array(4);
                for n in p.noticed {
                    e.u64(n);
                }
                KvOp::Put(b"s".to_vec(), e.into_bytes())
            }
        };
        let done = self.private.commit(vec![op], false);
        self.private_or_back(done)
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
                PrivateState::Sending(Some("too much is waiting for them already"))
            }
            None => PrivateState::Sending(self.private_waits_for(!post.lost.is_empty())),
        })
    }

    /// What a message said when it came. `None` if it is no message.
    pub fn private_shown(&self, id: &LetterId) -> Option<Shown> {
        let Some(k) = self.private.letters.get(id) else {
            let mut talks = self.private.talks.values();
            let newer = talks.find_map(|t| t.newer.get(id));
            return newer.filter(|l| !l.gone).map(|_| Shown::NeedsNewer);
        };
        let c = &k.letter().content;
        let shows = matches!(c, Content::Message { .. } | Content::Unknown { .. });
        shows.then(|| self.private.shown(id, k))
    }

    /// Deletes a message on this device. It doesn't come back: its ID stays.
    ///
    /// Nobody else notices, with one exception: one of your own that nobody
    /// else has yet is never sent. Otherwise, if it is one of your own and
    /// not everybody has it yet, its text stays in the file until they do,
    /// for 90 days at most. It doesn't show.
    ///
    /// Returns what that meant for the others. Say so, and if it is or may
    /// be out, offer to take it back for everybody ([`Content::Delete`]).
    pub fn private_forget(&mut self, id: &LetterId) -> Result<Forgotten, CoreError> {
        self.private_ready()?;
        let (now, others) = ((self.clock)(), {
            let people = self.private.letters.get(id).map(|k| &k.letter().people);
            let me = self.identity();
            let mut others = people.into_iter().flatten().filter(|p| **p != me);
            others.any(|p| self.is_person(p))
        });
        let p = &mut self.private;
        let would = p.would_forget(id);
        let mut ops = Vec::new();
        let newer = p.talks.iter().find(|(_, t)| t.newer.contains_key(id));
        if let Some(talk) = newer.map(|(talk, _)| *talk) {
            let any = p.forget_newer(&talk, id, &mut ops);
            let done = p.commit(ops, any);
            self.private_or_back(done)?;
            return Ok(Forgotten::OnlyHere);
        }
        let (me, mut keep) = (p.me, Vec::new());
        for (of, k) in p.says(id) {
            if would != Forgotten::NeverSent && p.posts.get(of).is_some_and(|p| p.is_open(&me)) {
                keep.push((*of, k.signed.clone()));
            }
        }
        for (of, signed) in keep {
            p.keep_whole(of, signed, &mut ops);
        }
        if would == Forgotten::NeverSent && others {
            p.reopen(id, &mut ops);
        }
        let Some(k) = p.letters.get_mut(id) else {
            return Ok(would);
        };
        let l = k.letter();
        let (talk, start, people) = (l.talk, l.start, l.people.clone());
        let mut any = k.strip();
        if would == Forgotten::NeverSent {
            k.seen = false; // as if it had never been
        }
        any |= p.strip(&talk, id, &mut ops); // and what changed it
        if would == Forgotten::NeverSent {
            p.drop_items(id, &mut ops);
            // It has its number. So that nobody misses it, it goes out
            // without what it said, and with the word that it was taken back.
            if others {
                let item = Item {
                    talk,
                    start,
                    people,
                    content: Content::Delete { target: *id },
                    queued_ms: now,
                    failed: None,
                };
                p.queue(item, &mut ops);
            }
        }
        let done = p.commit(ops, any);
        self.private_or_back(done)?;
        Ok(would)
    }

    /// What [`MemberCore::private_forget`] would mean for the others now.
    pub fn private_would_forget(&self, id: &LetterId) -> Forgotten {
        self.private.would_forget(id)
    }

    /// How many messages this device will never get: they waited more than
    /// 90 days, or for a device that was lost, or the server's disk was
    /// damaged. At most: some may be with another device of yours.
    pub fn private_missed(&self) -> u64 {
        self.private.news(0)
    }

    /// What came and can't be shown.
    pub fn private_unreadable(&self) -> Unreadable {
        let p = &self.private;
        let held = |s| p.held.values().filter(|h| h.standing == Some(s)).count() as u64;
        let (refused, agents) = (held(Standing::Refused), held(Standing::Agent));
        let newer = p.junk.values();
        let newer = newer.filter(|j| j.newer.is_some() && j.place.is_none());
        Unreadable {
            unopened: p.news(1),
            newer: newer.count() as u64 + agents,
            refused: p.news(2),
            waiting: p.held.len() as u64 - refused - agents,
        }
    }

    /// How many of your messages another device of yours never fetched in
    /// more than 90 days. It won't get them any more.
    pub fn private_undelivered(&self) -> u64 {
        self.private.news(3)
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

    /// What is said beside something that is on its way. `no_device`: nobody
    /// it is for has one that can get it.
    fn private_waits_for(&self, no_device: bool) -> Option<&'static str> {
        match self.private_waits() {
            Waiting::CatchingUp if no_device => Some(NO_DEVICE),
            Waiting::CatchingUp if self.caught_up() => None,
            why => Some(why.words()),
        }
    }

    /// Asks the server for what waits. After every sign-in.
    pub(crate) fn collect_private(&mut self) {
        self.private.disconnected();
        if !self.private.kv.is_open() {
            return; // off, or closed: what waits there goes on waiting
        }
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
        if !super::switch::is_on() {
            return Ok(());
        }
        // First of all: if what is in memory isn't on the disk, not one more
        // step may be taken with it.
        let tick = self.ticks();
        let waits = self.private.kv.failed() && self.private.try_at.is_some_and(|t| tick < t);
        let done = if waits {
            Ok(())
        } else {
            self.private_or_back(Ok(()))
        };
        if let Some((until, number)) = self.private.resting
            && (tick >= until || self.private.kv.number() > number)
        {
            self.private.resting = None;
            self.private.changed = true;
            if *self.auth() == AuthState::Ready {
                self.collect_private();
            }
        }
        let p = &self.private;
        let works = p.kv.is_open() && !p.kv.failed() && p.resting.is_none();
        let done = if done.is_ok() && works {
            let number = p.kv.number();
            let done = self.step_private();
            if done.is_ok() && self.private.kv.number() > number {
                self.private.failures = 0;
            }
            self.private_or_back(done)
        } else {
            done
        };
        if std::mem::take(&mut self.private.changed) {
            self.emit(CoreEvent::PrivateChanged);
        }
        done
    }

    fn step_private(&mut self) -> Result<(), CoreError> {
        let tick = self.ticks();
        if tick.is_multiple_of(TIDY) {
            self.private.kv.tidy();
        }
        self.private.day_passes(tick, (self.clock)())?;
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
                let kept = self.groups.engine_mut().lend_key_log(self.node.store());
                let done = self.private_send(kept.log());
                self.groups.engine_mut().return_key_log(kept);
                done?;
            }
            return Ok(());
        }
        self.private_sign(None)
    }

    fn private_send(&mut self, log: &KeyLog) -> Result<(), CoreError> {
        self.private_sign(Some(log))?;
        self.private_astray(log)?;
        self.private_out(log)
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
        let tick = self.ticks();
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
                        if post.sent && p.day > post.day.saturating_add(LONG) {
                            // Nobody waits for it any more.
                            let mine = post.stops.iter().any(|s| s.whose == me);
                            over.push((*id, mine));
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
                    let came = p.came.entry(id).or_insert((None, envelope));
                    // It may come a second time, and then with a proof.
                    came.0 = came.0.or(root);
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
                        if p.is_for_others(&letter, &device) {
                            p.out.insert(letter);
                        }
                        p.full.remove(&device);
                    }
                }
                MailMsg::NotTaken { id, why } => {
                    let flew = p.flying.remove(&id).map(|(l, d, _)| (l, d));
                    let had = p.copies.get(&id).copied();
                    let Some((letter, device)) = flew.or(had) else {
                        continue;
                    };
                    if had.is_some()
                        && let Some(post) = p.posts.get(&letter)
                    {
                        // A copy that had to make room.
                        let post = changed.entry(letter).or_insert_with(|| post.clone());
                        for s in post.stops.iter_mut().filter(|s| s.device == device) {
                            s.taken = None;
                        }
                    }
                    let later = match why {
                        NotTaken::Full => {
                            p.changed |= p.full.insert(device, tick + FULL_FOR).is_none();
                            0
                        }
                        NotTaken::Soon => SOON_FOR,
                        NotTaken::Size | NotTaken::Other(_) => FULL_FOR,
                        NotTaken::Gone | NotTaken::Slow => NO_FOR,
                    };
                    p.not_before.insert((letter, device), tick + later);
                    if why == NotTaken::Gone
                        && !there.contains(&device)
                        && let Some(post) = p.posts.get(&letter)
                    {
                        let post = changed.entry(letter).or_insert_with(|| post.clone());
                        post.without(&device, &me);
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
        for (id, mine) in over {
            p.forget_post(&id);
            ops.push(KvOp::Delete(key(b"p/", &id.0)));
            if mine {
                p.undelivered += 1;
                p.changed = true;
                ops.push(p.counts());
            }
        }
        let compact = p.everybody_has(&mut ops);
        p.commit(ops, compact)?;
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

    /// Whether it was signed with a device that is or was one of its
    /// author's. Whether it counts is for whoever can read it.
    fn is_theirs(&self, by: &By) -> bool {
        let store = self.store();
        let view = store.membership();
        let all = view.graph().closure_of_ids(&view.heads());
        by.community == store.community() && view.identities().names(&by.author, &by.device, &all)
    }

    /// The same, and it still is, and its author is in the community. This
    /// version can't judge a letter of a later one. So nobody who was put out
    /// gets a line with it into a conversation.
    fn is_theirs_now(&self, by: &By) -> bool {
        let devices = self.store().membership().devices_of(&by.author);
        self.state().is_member(&by.author) && devices.iter().any(|(d, _)| *d == by.device)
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
        let (mut filled, mut newer_ones, mut compact) = (Vec::new(), Vec::new(), false);
        for (id, (root, envelope)) in came {
            let engine = self.groups.engine();
            let opened = split(&envelope);
            let opened = opened.and_then(|(kem, ct)| engine.open_sealed(&info, kem, ct));
            let plain = opened.as_deref().and_then(unpad);
            let read = plain.map(Signed::decode);
            let (from_member, shows) = match &read {
                Some(Err(Unread::Newer(by))) => (self.is_theirs(by), self.is_theirs_now(by)),
                _ => (false, false),
            };
            let p = &mut self.private;
            let letter = match read {
                Some(Ok(l)) if l.letter().community == community => l,
                Some(Err(Unread::Newer(by))) => {
                    let place = by.place.as_ref().filter(|p| p.people.contains(&me));
                    if let Some(place) = place.filter(|_| from_member && shows) {
                        if p.has_newer(&place.talk, &place.id) {
                            continue;
                        }
                        newer_ones.push((place.talk, place.id));
                    }
                    let newer = plain.filter(|_| from_member).map(|bytes| Newer {
                        by,
                        arrived: now,
                        bytes,
                        had: &had,
                        root,
                        shows,
                    });
                    ops.extend(p.cant_read(&id, newer));
                    continue;
                }
                _ => {
                    ops.extend(p.cant_read(&id, None));
                    continue;
                }
            };
            if !letter.letter().people.contains(&me) {
                ops.extend(p.cant_read(&id, None));
                continue;
            }
            let lid = letter.id();
            // Somebody else in a group can hand a letter over without what
            // it said. That must not keep the real one out. And its text is
            // what its author signed, whenever that comes.
            if let Some(k) = p.letters.get(&lid) {
                if !k.deleted && k.signed.is_bare() && !letter.is_bare() {
                    filled.push((letter.letter().talk, lid));
                    compact |= p.keep(letter, k.arrived, &mut ops);
                }
                continue;
            }
            let day = p.day;
            let held = p.held.entry(lid).or_insert_with(|| Held {
                letter: letter.clone(),
                arrived: now,
                day,
                had: had.clone(),
                root: None,
                standing: None,
            });
            if held.letter.is_bare() {
                held.letter = letter;
            }
            // It may come a second time, and then with a proof.
            held.root = held.root.or(root);
            ops.push(KvOp::Put(key(b"w/", &lid.0), held.encode()));
            p.judge.insert(lid);
        }
        self.groups.maybe_kill(Kill::BeforeMailKept)?;
        self.private.commit(ops, compact)?;
        newer_ones.retain(|(talk, id)| {
            let t = self.private.talks.get(talk);
            t.is_some_and(|t| t.newer.get(id).is_some_and(|l| !l.gone))
        });
        for (talk, id) in filled.into_iter().chain(newer_ones) {
            self.emit(CoreEvent::Private { talk, id });
        }
        self.groups.maybe_kill(Kill::BeforeGot)?;
        for ids in ids.chunks(MAX_IDS) {
            let ids = ids.to_vec();
            self.send_mail(&MailMsg::Got { ids });
        }
        Ok(())
    }

    /// Looks at what doesn't count yet, whenever something is known that
    /// could change that: all of it if the membership log grew, and if
    /// there are other statements only what waits for one.
    fn judge_private(&mut self) -> Result<(), CoreError> {
        if self.private.held.is_empty() {
            return Ok(());
        }
        let len = self.store().membership().graph().len();
        let p = &self.private;
        let waits = |h: &Held| h.standing == Some(Standing::Waits) && h.root.is_some();
        let waiting: Vec<LetterId> = p.held.iter().filter(|h| waits(h.1)).map(|h| *h.0).collect();
        let statements = if waiting.is_empty() {
            p.judged.1.clone()
        } else {
            self.store().statement_ids()
        };
        let p = &mut self.private;
        if p.judged.0 != len {
            p.judge.extend(p.held.keys());
        } else if p.judged.1 != statements {
            p.judge.extend(waiting);
        }
        p.judged = (len, statements);
        if p.judge.is_empty() {
            return Ok(());
        }
        let now: Vec<LetterId> = p.judge.iter().take(JUDGED).copied().collect();
        let (store, mut found) = (self.store(), Vec::new());
        for id in now {
            let Some(h) = self.private.held.get(&id) else {
                continue;
            };
            let l = h.letter.letter();
            let standing = store.letter_standing(&Claim {
                author: &l.author,
                device: &l.device,
                heads: &l.heads,
                had: &h.had,
                root: h.root.as_ref(),
            });
            found.push((l.ts, l.n, id, standing));
        }
        found.sort_unstable_by_key(|f| (f.0, f.1, f.2));
        let p = &mut self.private;
        let (mut ops, mut compact, mut new) = (Vec::new(), false, Vec::new());
        for (_, _, id, standing) in found {
            p.judge.remove(&id);
            #[cfg(test)]
            {
                p.judgements += 1;
            }
            let Some(h) = p.held.get_mut(&id) else {
                continue;
            };
            p.changed |= standing != Standing::Counts && h.standing != Some(standing);
            h.standing = Some(standing);
            if standing == Standing::Never {
                p.let_go(&id, &mut ops);
            }
            if standing == Standing::Counts
                && let Some(h) = p.held.remove(&id)
            {
                ops.push(KvOp::Delete(key(b"w/", &id.0)));
                new.push((h.letter.letter().talk, id));
                compact |= p.keep(h.letter, h.arrived, &mut ops);
            }
        }
        if self.private.judge.is_empty() {
            self.hold_less(&mut ops);
        }
        let p = &mut self.private;
        if !ops.is_empty() {
            ops.push(p.counts());
            p.commit(ops, compact)?;
        }
        for (talk, id) in new {
            self.emit(CoreEvent::Private { talk, id });
        }
        Ok(())
    }

    fn hold_less(&mut self, ops: &mut Vec<KvOp>) {
        let mut theirs: BTreeMap<IdentityId, Vec<PublicKey>> = BTreeMap::new();
        for h in self.private.held.values() {
            let who = h.letter.letter().author;
            theirs.entry(who).or_insert_with(|| {
                let devices = self.store().membership().devices_of(&who);
                devices.into_iter().map(|(d, _)| d).collect()
            });
        }
        // One that was removed was theirs as well, if the letter's own heads
        // say so: then it is refused, or waits, only for what came after.
        let store = self.store();
        let stood = |h: &Held| {
            let after = matches!(h.standing, Some(Standing::Refused | Standing::Waits));
            after && h.letter.letter().heads.iter().all(|id| store.contains(id))
        };
        let stood = self.private.held.values().filter(|h| stood(h));
        let known: BTreeSet<PublicKey> = stood.map(|h| h.letter.letter().device).collect();
        let mine = |l: &Letter| {
            known.contains(&l.device)
                || theirs.get(&l.author).is_some_and(|d| d.contains(&l.device))
        };
        self.private.hold_less(mine, ops);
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
        let (mut compact, mut signed) = (false, Vec::new());
        for n in queued {
            let Some(item) = self.private.items.get(&n).cloned() else {
                continue;
            };
            let mut why = None;
            let back = matches!(item.content, Content::Delete { .. });
            // (Taking something back is never too late.)
            if !back && now.saturating_sub(item.queued_ms) >= self.outbox_limit_ms {
                why = Some(if self.private.no_device.contains(&n) {
                    format!("It had to wait too long: {NO_DEVICE}.")
                } else {
                    self.private_waits().expired(self.outbox_limit_ms)
                });
            } else if let Some(log) = log {
                let mut others = item.people.iter().filter(|p| **p != me);
                let alone = !others.any(|p| self.is_person(p));
                if alone && !back {
                    why = Some("They aren't in this community any more.".into());
                } else {
                    let (stops, mut left_out, lost) = self.private_stops(log, &item.people);
                    if !alone && stops.iter().all(|s| s.whose == me) {
                        // They never signed in yet.
                        self.private.changed |= self.private.no_device.insert(n);
                        continue;
                    }
                    self.private.no_device.remove(&n);
                    let heads = self.store().membership().heads();
                    if heads.len() > MAX_HEADS {
                        continue; // the server ties them together
                    }
                    let left_out_all = left_out.len() as u64;
                    left_out.truncate(MAX_LEFT_OUT);
                    let stated = self.store().last_removal_stated().map(|s| Stated {
                        device: s.device,
                        n: s.seq,
                        id: s.id(),
                    });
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
                        stated,
                        left_out,
                        left_out_all,
                        ts: item.queued_ms,
                        // A reaction that an app can't show is no loss.
                        quiet: matches!(item.content, Content::React { .. }),
                        content: item.content,
                    };
                    let salt = random_bytes().map_err(|_| CoreError::NoRandomness)?;
                    let letter = letter.sign(&self.profile.device, &salt);
                    let post = Post {
                        sent: alone, // everybody else has it: nobody
                        day: p.day,
                        failed: None,
                        stops,
                        lost,
                        stayed: false,
                    };
                    let id = letter.id();
                    signed.push((n, item.talk, id));
                    p.look_astray(&id, &post);
                    ops.push(KvOp::Put(counter, number.to_be_bytes().to_vec()));
                    ops.push(KvOp::Delete(key(b"q/", &n.to_be_bytes())));
                    ops.push(p.put_post(id, post));
                    p.items.remove(&n);
                    // A change to something that was deleted here meanwhile.
                    let l = letter.letter();
                    if p.is_gone(&id, l) && !p.is_taken_back(&id, l) {
                        p.keep_whole(id, letter.clone(), &mut ops);
                    }
                    compact |= p.keep(letter, now, &mut ops);
                    continue;
                }
            }
            // Nobody is left to tell, or nobody here wants to know of a change
            // to what was deleted here: then its text goes too.
            let p = &mut self.private;
            let gone = |id: &LetterId| p.letters.get(id).is_some_and(|k| k.deleted);
            if why.is_some()
                && (back || matches!(&item.content, Content::Edit { target, .. } if gone(target)))
            {
                p.items.remove(&n);
                ops.push(KvOp::Delete(key(b"q/", &n.to_be_bytes())));
                compact = true;
                continue;
            }
            if let Some(i) = self.private.items.get_mut(&n)
                && why.is_some()
            {
                i.failed = why;
                self.private.changed = true;
                ops.push(KvOp::Put(key(b"q/", &n.to_be_bytes()), i.encode()));
            }
        }
        self.private.commit(ops, compact)?;
        for (item, talk, id) in signed {
            self.emit(CoreEvent::PrivateSigned { item, talk, id });
        }
        self.groups.maybe_kill(Kill::BeforeDrop)
    }

    /// The devices that something for `people` goes to: theirs, and mine but
    /// this one. A device without a key package never signed in; it starts
    /// without earlier messages. Those of others are returned as left out.
    /// Somebody else who has only such devices is returned as well: it waits
    /// for them. Whoever isn't here any more gets nothing.
    fn private_stops(
        &self,
        log: &KeyLog,
        people: &[IdentityId],
    ) -> (Vec<Stop>, Vec<PublicKey>, Vec<IdentityId>) {
        let view = self.store().membership();
        let (mut stops, mut left_out, mut lost) = (Vec::new(), Vec::new(), Vec::new());
        for who in people.iter().filter(|p| self.is_person(p)) {
            let (had, named) = (stops.len(), left_out.len());
            for (device, _) in view.devices_of(who) {
                let mut kps = log.kps.get(&device).into_iter().flatten();
                let there = kps.any(|k| k.identity == *who);
                if device == self.profile.device.public() {
                    continue;
                }
                if there {
                    stops.push(Stop {
                        device,
                        whose: *who,
                        taken: None,
                    });
                } else if *who != self.identity() {
                    left_out.push(device);
                }
            }
            if stops.len() == had && *who != self.identity() {
                left_out.truncate(named);
                lost.push(*who);
            }
        }
        (stops, left_out, lost)
    }

    /// Letters for somebody whose devices were all gone by the time they were
    /// handed over, or who hadn't signed in yet: to the ones that they have
    /// now, if they are still here.
    fn private_astray(&mut self, log: &KeyLog) -> Result<(), CoreError> {
        let me = self.identity();
        let mut sent = Vec::new();
        for id in std::mem::take(&mut self.private.astray) {
            let Some(post) = self.private.posts.get(&id) else {
                continue;
            };
            let mut post = post.clone();
            let before = post.lost.len();
            post.lost.retain(|who| self.is_person(who));
            let (stops, _, lost) = self.private_stops(log, &post.lost);
            post.stops.extend(stops);
            post.lost = lost;
            if !post.lost.is_empty() {
                self.private.astray.insert(id); // none is ready yet
            }
            if post.lost.len() == before {
                continue;
            }
            if post.only_mine(&me) && post.lost.is_empty() && !post.sent {
                post.failed = Some("They aren't in this community any more.".into());
                self.private.changed = true;
            }
            if !post.sent && self.private.is_sent(&post) {
                post.sent = true;
                sent.push(id);
            }
            let op = self.private.put_post(id, post);
            self.private.commit(vec![op], false)?;
        }
        for id in sent {
            self.emit(CoreEvent::PrivateSent(id));
        }
        Ok(())
    }

    /// Whether something can be handed over now.
    fn private_due(&mut self) -> bool {
        let tick = self.ticks();
        let p = &mut self.private;
        p.lose_flights((tick + 1).saturating_sub(AGAIN));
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
            let signed = p.whole.get(&id).or(p.letters.get(&id).map(|k| &k.signed));
            let plain = signed.and_then(|s| pad(&s.bytes()));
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

/// One of everything that this app writes down, with `signed` in it
/// (`tests/golden.rs`).
#[cfg(test)]
pub(crate) fn samples(signed: &Signed) -> Vec<(&'static str, Vec<u8>)> {
    let l = signed.letter();
    let taken = Taken {
        run: [1; 16],
        receipt: [2; 64],
        envelope: Hash([3; 32]),
    };
    let stop = |n: u8, taken| Stop {
        device: PublicKey([n; 32]),
        whose: Hash([n; 32]),
        taken,
    };
    let post = Post {
        sent: false,
        day: 7,
        failed: Some("why".into()),
        stops: vec![stop(5, Some(taken)), stop(6, None)],
        lost: vec![Hash([7; 32])],
        stayed: false,
    };
    let item = Item {
        talk: l.talk,
        start: l.start,
        people: l.people.clone(),
        content: l.content.clone(),
        queued_ms: 8,
        failed: None,
    };
    let held = Held {
        letter: signed.clone(),
        arrived: 9,
        day: 10,
        had: vec![Hash([1; 32])],
        root: Some(Hash([2; 32])),
        standing: None,
    };
    let kept = Kept {
        signed: signed.clone(),
        arrived: 11,
        deleted: false,
        seen: true,
    };
    assert_eq!(
        Post::decode(&post.encode()).map(|p| p.encode()),
        Ok(post.encode())
    );
    assert_eq!(
        Item::decode(&item.encode()).map(|i| i.encode()),
        Ok(item.encode())
    );
    assert_eq!(
        Held::decode(&held.encode()).map(|h| h.encode()),
        Ok(held.encode())
    );
    assert_eq!(
        Kept::decode(&kept.encode()).map(|k| k.encode()),
        Ok(kept.encode())
    );
    vec![
        ("app_letter", kept.encode()),
        ("app_waits", held.encode()),
        ("app_unsigned", item.encode()),
        ("app_handing_over", post.encode()),
    ]
}
