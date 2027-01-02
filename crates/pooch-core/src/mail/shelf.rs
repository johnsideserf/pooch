//! Where the server keeps envelopes until they are fetched: one file,
//! `mailbox.slots`, in the host profile.
//!
//! It must not say more than "something waits for this device since that
//! day". A store that appends ([`pooch_store::KvStore`]) would: what a
//! person hands over at once lies side by side in it, in the order it came,
//! and what was deleted stays until the file is tidied up. One file per
//! mailbox would too: the file system notes to the microsecond when each was
//! changed. So:
//!
//! - **One file of slots**, all of the same size. An envelope takes 1, 2, 4,
//!   8 or 14 of them, **each at a random free place**.
//! - **Deleting overwrites** the slots with zeros, in place, before the
//!   server does anything else. (What the disk itself keeps of old data, and
//!   copies of the file, are out of its reach.)
//! - When it is full it doubles in size, with free slots all over the new
//!   half. That is the only trace of an order: what lies in the new half
//!   came after that.
//!
//! ```text
//! file   = "POOCHBX2"  run[400]  slot*
//! run    = run:16  last:u64  day:u32  day0:u32  check:16              48 bytes
//! slot   = kind:u8 part:u8 parts:u8 0  for:32  id:32  day:u32  n:u32
//!          check of these:8  check of all:16  data:2048             2148 bytes
//! kind   = 0 free / 1 envelope / 2 record / 3 missed / 4 way
//! ```
//!
//! - **record**: there is one ([`Record`]). `n` counts up; the highest is
//!   it.
//! - **missed**: how many envelopes for a device are gone. `for` can also be
//!   a person who has no device at the moment.
//! - **way**: the way from an envelope to the root of tree `n`
//!   ([`pooch_wire::posted`]).
//! - **run**: every run of the server in the last months, with the number of
//!   envelopes it had written down by the end. A server that was put back
//!   from a backup doesn't know the run, or has a lower number. That is how
//!   it can tell from a receipt that something was lost.
//!
//! **Days** are counted here and not taken from the clock: a day has passed
//! if the clock shows a later date and the server ran for 20 hours since the
//! last one, or was started. A clock that is wrong can't delete anything by
//! that. While the server is off, things only wait longer.
//!
//! **Trouble with the disk** ends nothing. What can't be written isn't
//! taken. An envelope that can't be read is counted as missed; if not even
//! its header can, whoever runs the server hears of it. What can't be wiped
//! is wiped later. If the disk doesn't say that all is written, what came
//! since the last time is let go of, and its sender hands it over again.
//!
//! Every slot has a checksum. One that was half written when the power went
//! has a wrong one and is wiped at the next start; nobody was told that it
//! had been taken.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;

use pooch_crypto::{PublicKey, aead, hash_blake3, random_bytes};
use pooch_store::StoreError;
use pooch_store::files::{Privacy, write_atomic};
use pooch_wire::codec::{Dec, Enc};
use pooch_wire::posted::{Tree, Way};
use pooch_wire::{EntryId, Hash, WireError};

use super::{EnvelopeId, KEEP_DAYS, Receipt, Run, sized};
use crate::error::CoreError;

/// File name in a host profile.
pub(crate) const FILE: &str = "mailbox.slots";

const MAGIC: &[u8; 8] = b"POOCHBX2";
const RUN: usize = 48;
/// The most runs that it remembers.
const MAX_RUNS: usize = 400;
pub(crate) const BASE: usize = MAGIC.len() + MAX_RUNS * RUN;
pub(crate) const HEAD: usize = 100;
const SAID: usize = 76;
/// Bytes of an envelope in one slot.
pub(crate) const DATA: usize = 2048;
pub(crate) const SLOT: usize = HEAD + DATA;
/// Slots in a new file.
const FIRST: u32 = 64;

const ENVELOPE: u8 = 1;
const RECORD: u8 = 2;
const MISSED: u8 = 3;
const WAY: u8 = 4;

/// More heads than this aren't noted: see [`Shelf::was_at`].
const MAX_NOTED: usize = 40;

/// One envelope that waits.
#[derive(Clone, Debug)]
struct Waits {
    slots: Vec<u32>,
    day: u32,
    way: Option<u32>,
}

/// What the server has to remember besides envelopes.
#[derive(Clone, Debug, Default)]
struct Record {
    /// The heads of the membership log that the mailbox knows. Empty: too
    /// many to note.
    heads: Option<Vec<EntryId>>,
    /// How many trees there were.
    trees: u32,
    /// The root of the last one, until a statement carries it.
    root: Option<Hash>,
    /// Days counted, and the date by the clock when it last changed.
    day: u32,
    date: u32,
    /// What receipts are sealed with. It is in a backup as well, with the
    /// counts of that time.
    key: [u8; 32],
}

/// The file, and what is in it.
#[derive(Debug)]
pub(crate) struct Shelf {
    file: File,
    slots: u32,
    free: Vec<u32>,
    /// To be wiped as soon as the disk lets us.
    unwiped: Vec<u32>,
    waiting: BTreeMap<PublicKey, BTreeMap<EnvelopeId, Waits>>,
    /// Slots of envelopes for each device, and altogether.
    used: BTreeMap<PublicKey, usize>,
    all: usize,
    /// How many, in which slot, and the name of the count.
    missed: BTreeMap<PublicKey, (u64, u32, Hash)>,
    record: Record,
    /// Its number and slot.
    record_at: (u32, Option<u32>),
    runs: BTreeMap<usize, RunRow>,
    run: Run,
    taken: u64,
    dirty: bool,
    /// What was taken, and which slots were wiped, since the last time that
    /// everything was on the disk.
    fresh: Vec<(PublicKey, EnvelopeId)>,
    wiped: Vec<u32>,
    building: Option<Building>,
    /// Slots that made no sense when the file was opened.
    nonsense: usize,
    /// The file was none, and another one was begun.
    aside: bool,
    /// Writes fail from now on, as on a full disk (tests).
    #[cfg(test)]
    pub(crate) disk_full: bool,
    /// The next [`Shelf::sync`] fails (tests).
    #[cfg(test)]
    pub(crate) sync_fails: bool,
    /// The disk is full when a root is stated (tests).
    #[cfg(test)]
    pub(crate) root_stays: bool,
}

/// A tree whose ways aren't all written down yet.
#[derive(Debug)]
struct Building {
    tree: Tree,
    left: Vec<(PublicKey, EnvelopeId)>,
    /// What to note when it is done.
    heads: Vec<EntryId>,
    /// So often something couldn't be written.
    tries: u32,
}

/// Ticks for which it waits for a disk that is full (10 seconds): no
/// statement is signed meanwhile. After that what couldn't be written down
/// goes without its way.
const PATIENCE: u32 = 200;
/// Ways that are written down in one tick.
const PIECE: usize = 1024;

#[derive(Clone, Copy, Debug)]
struct RunRow {
    run: Run,
    last: u64,
    day: u32,
    since: u32,
}

/// What a slot's header says.
#[derive(Clone, Copy)]
struct Head {
    kind: u8,
    part: u8,
    parts: u8,
    to: PublicKey,
    id: Hash,
    day: u32,
    n: u32,
}

fn check(bytes: &[&[u8]]) -> [u8; 16] {
    let all: Vec<u8> = bytes.concat();
    let mut out = [0; 16];
    out.copy_from_slice(&hash_blake3(&all).0[..16]);
    out
}

fn array<const N: usize>(b: &[u8]) -> [u8; N] {
    let mut out = [0; N];
    out.copy_from_slice(&b[..N]);
    out
}

fn slot_bytes(h: &Head, data: &[u8]) -> Vec<u8> {
    let mut b = vec![h.kind, h.part, h.parts, 0];
    b.extend_from_slice(&h.to.0);
    b.extend_from_slice(&h.id.0);
    b.extend_from_slice(&h.day.to_le_bytes());
    b.extend_from_slice(&h.n.to_le_bytes());
    let mut data = data.to_vec();
    data.resize(DATA, 0);
    let (said, all) = (check(&[&b]), check(&[&b, &data]));
    b.extend_from_slice(&said[..HEAD - SAID - 16]);
    b.extend_from_slice(&all);
    b.extend_from_slice(&data);
    b
}

/// The header, if that is right, and the data, if that is too.
fn read_slot(b: &[u8]) -> Option<(Head, Option<&[u8]>)> {
    let (head, data) = b.split_at(HEAD);
    let (said, sums) = head.split_at(SAID);
    let (sum, all) = sums.split_at(HEAD - SAID - 16);
    if check(&[said])[..sum.len()] != *sum {
        return None;
    }
    let h = Head {
        kind: said[0],
        part: said[1],
        parts: said[2],
        to: PublicKey(array(&said[4..])),
        id: Hash(array(&said[36..])),
        day: u32::from_le_bytes(array(&said[68..])),
        n: u32::from_le_bytes(array(&said[72..])),
    };
    Some((h, (check(&[said, data]) == all).then_some(data)))
}

impl RunRow {
    fn bytes(&self) -> Vec<u8> {
        let mut b = self.run.to_vec();
        b.extend_from_slice(&self.last.to_le_bytes());
        b.extend_from_slice(&self.day.to_le_bytes());
        b.extend_from_slice(&self.since.to_le_bytes());
        let sum = check(&[&b]);
        b.extend_from_slice(&sum);
        b
    }

    fn read(b: &[u8]) -> Option<RunRow> {
        let (said, sum) = b.split_at(RUN - 16);
        (check(&[said]) == sum).then(|| RunRow {
            run: array(said),
            last: u64::from_le_bytes(array(&said[16..])),
            day: u32::from_le_bytes(array(&said[24..])),
            since: u32::from_le_bytes(array(&said[28..])),
        })
    }
}

impl Record {
    fn bytes(&self) -> Vec<u8> {
        let mut e = Enc::new();
        let heads = self.heads.as_ref();
        e.array(6)
            .opt(&heads, |e, heads| {
                let some = heads.len() <= MAX_NOTED;
                e.list(if some { heads } else { &[] }, |e, h| {
                    e.hash(h);
                });
            })
            .u64(self.trees.into())
            .opt(&self.root, |e, r| {
                e.hash(r);
            })
            .u64(self.day.into())
            .u64(self.date.into())
            .bytes(&self.key);
        e.into_bytes()
    }

    fn read(b: &[u8]) -> Result<Record, WireError> {
        let mut d = Dec::new(b);
        d.array_of(6)?;
        Ok(Record {
            heads: d.opt(|d| d.list(|d| d.hash()))?,
            trees: d.u32()?,
            root: d.opt(|d| d.hash())?,
            day: d.u32()?,
            date: d.u32()?,
            key: sized(&mut d)?,
        })
    }
}

fn random<const N: usize>() -> Result<[u8; N], CoreError> {
    random_bytes().map_err(|_| CoreError::NoRandomness)
}

fn random_below(n: usize) -> Result<usize, CoreError> {
    Ok((u64::from_le_bytes(random()?) % (n.max(1) as u64)) as usize)
}

/// Whether `path` is such a file.
fn is_one(path: &Path) -> bool {
    let mut head = vec![0; BASE];
    // One that can't be opened at all stays where it is; that is for whoever
    // runs the server.
    let Ok(mut f) = File::open(path) else {
        return true;
    };
    f.read_exact(&mut head).is_ok() && head.starts_with(MAGIC)
}

impl Shelf {
    /// Opens the file in the profile folder `dir`, or makes it.
    pub(crate) fn open(dir: &Path) -> Result<Shelf, CoreError> {
        let path = dir.join(FILE);
        let aside = path.exists() && !is_one(&path);
        if aside {
            // Nothing in it can be used. That must not keep the community
            // from starting. Apps hand over again what they still have.
            let away = dir.join(format!("{FILE}.damaged"));
            std::fs::rename(&path, &away).map_err(|source| StoreError::Io {
                path: path.clone(),
                doing: "set aside",
                source,
            })?;
        }
        if !path.exists() {
            let mut b = MAGIC.to_vec();
            b.resize(BASE, 0);
            write_atomic(&path, &b, Privacy::OwnerOnly)?;
        }
        let io = |doing, source| {
            CoreError::Store(StoreError::Io {
                path: path.clone(),
                doing,
                source,
            })
        };
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)
            .map_err(|e| io("open", e))?;
        let len = file.metadata().map_err(|e| io("read", e))?.len();
        let mut head = vec![0; BASE];
        file.read_exact(&mut head).map_err(|e| io("read", e))?;
        let rows = head[MAGIC.len()..].chunks(RUN).enumerate();
        let runs = rows.filter_map(|(n, b)| Some((n, RunRow::read(b)?)));
        let mut s = Shelf {
            slots: u32::try_from((len - BASE as u64) / SLOT as u64).unwrap_or(u32::MAX),
            file,
            free: Vec::new(),
            unwiped: Vec::new(),
            waiting: BTreeMap::new(),
            used: BTreeMap::new(),
            all: 0,
            missed: BTreeMap::new(),
            record: Record {
                key: random()?,
                ..Record::default()
            },
            record_at: (0, None),
            runs: runs.collect(),
            run: random()?,
            taken: 0,
            dirty: false,
            fresh: Vec::new(),
            wiped: Vec::new(),
            building: None,
            nonsense: 0,
            aside,
            #[cfg(test)]
            disk_full: false,
            #[cfg(test)]
            sync_fails: false,
            #[cfg(test)]
            root_stays: false,
        };
        s.look()?;
        Ok(s)
    }

    /// Goes through all slots, and wipes what makes no sense.
    fn look(&mut self) -> Result<(), CoreError> {
        let mut bad = Vec::new();
        // Envelopes: how many parts, those found, and whether one of them
        // was damaged.
        let mut found: BTreeMap<(PublicKey, EnvelopeId), (Waits, bool)> = BTreeMap::new();
        let mut ways: Vec<(Head, u32)> = Vec::new();
        let mut b = vec![0; SLOT];
        // Slots that couldn't be read, and those with a damaged header: they
        // can belong to anything.
        let (mut unread, mut no_head) = (0, 0);
        for n in 0..self.slots {
            // Perhaps it can be read at the next start.
            if self.read_at(n, &mut b).is_err() {
                self.nonsense += 1;
                unread += 1;
                continue;
            }
            if b.iter().all(|x| *x == 0) {
                self.free.push(n);
                continue;
            }
            let Some((h, data)) = read_slot(&b) else {
                self.nonsense += 1;
                no_head += 1;
                bad.push(n);
                continue;
            };
            match (h.kind, data) {
                (ENVELOPE, data) => {
                    let of = found.entry((h.to, h.id)).or_insert_with(|| {
                        let slots = vec![u32::MAX; usize::from(h.parts)];
                        let (day, way) = (h.day, None);
                        (Waits { slots, day, way }, false)
                    });
                    of.1 |= data.is_none();
                    match of.0.slots.get_mut(usize::from(h.part)) {
                        Some(place) if *place == u32::MAX => *place = n,
                        _ => bad.push(n),
                    }
                }
                (WAY, Some(_)) => ways.push((h, n)),
                (RECORD, Some(data)) => match Record::read(data) {
                    Ok(r) if self.record_at.1.is_none() || h.n > self.record_at.0 => {
                        bad.extend(self.record_at.1);
                        self.record = r;
                        self.record_at = (h.n, Some(n));
                    }
                    _ => bad.push(n),
                },
                (MISSED, Some(data)) => {
                    let count = u64::from_le_bytes(array(data));
                    match self.missed.get(&h.to) {
                        // It was being replaced by a higher count.
                        Some((more, _, _)) if *more >= count => bad.push(n),
                        old => {
                            bad.extend(old.map(|o| o.1));
                            self.missed.insert(h.to, (count, n, h.id));
                        }
                    }
                }
                _ => {
                    self.nonsense += 1;
                    bad.push(n);
                }
            }
        }
        if self.record_at.1.is_none() && self.free.len() < self.slots as usize {
            // What it noted is lost. So it can't tell who was there, and what
            // has a way keeps it. Days go on from the newest.
            let days = found.values().map(|(w, _)| w.day);
            self.record.day = days.max().unwrap_or(0);
            self.record.trees = ways.iter().map(|(h, _)| h.n).max().unwrap_or(0);
            self.record.heads = Some(Vec::new());
        }
        let mut damaged = Vec::new();
        for ((to, id), (w, broken)) in found {
            let whole = !w.slots.contains(&u32::MAX);
            if whole && !broken {
                self.waits_now(to, id, w);
                continue;
            }
            if !whole && unread > 0 {
                continue; // perhaps all of it is there at the next start
            }
            bad.extend(w.slots.iter().filter(|n| **n != u32::MAX));
            // (A part is missing without any damage if the server stopped
            // while it took it. Nobody was told that it had it.)
            if whole || no_head > 0 {
                damaged.push(to);
            }
        }
        for (h, n) in ways {
            let w = self.waiting.get_mut(&h.to).and_then(|w| w.get_mut(&h.id));
            match w {
                // From a tree that never got into the record: the server
                // stopped in between, and makes it anew.
                Some(w) if h.n <= self.record.trees && w.way.is_none() => w.way = Some(n),
                _ => bad.push(n),
            }
        }
        self.wipe(&bad);
        for to in damaged {
            self.add_missed(&to, 1)?;
        }
        if self.record_at.1.is_none() {
            self.save_record()?;
        }
        Ok(())
    }

    fn waits_now(&mut self, to: PublicKey, id: EnvelopeId, w: Waits) {
        *self.used.entry(to).or_default() += w.slots.len();
        self.all += w.slots.len();
        self.waiting.entry(to).or_default().insert(id, w);
    }

    fn at(slot: u32) -> SeekFrom {
        SeekFrom::Start(BASE as u64 + u64::from(slot) * SLOT as u64)
    }

    fn read_at(&mut self, slot: u32, b: &mut [u8]) -> std::io::Result<()> {
        self.file.seek(Self::at(slot))?;
        self.file.read_exact(b)
    }

    fn write(&mut self, at: SeekFrom, b: &[u8]) -> std::io::Result<()> {
        #[cfg(test)]
        if self.disk_full {
            return Err(std::io::ErrorKind::StorageFull.into());
        }
        self.dirty = true;
        self.file.seek(at)?;
        self.file.write_all(b)
    }

    fn wipe(&mut self, slots: &[u32]) {
        for n in slots {
            match self.write(Self::at(*n), &[0; SLOT]) {
                Ok(()) => {
                    self.free.push(*n);
                    self.wiped.push(*n);
                }
                Err(_) => self.unwiped.push(*n),
            }
        }
    }

    /// Writes into a random free slot. `None` if the disk is full, or
    /// doesn't work.
    fn place(&mut self, h: &Head, data: &[u8]) -> Result<Option<u32>, CoreError> {
        if self.free.is_empty() {
            let more = self.slots.max(FIRST);
            let Some(all) = self.slots.checked_add(more) else {
                return Ok(None);
            };
            let len = BASE as u64 + u64::from(all) * SLOT as u64;
            if self.file.set_len(len).is_err() {
                return Ok(None);
            }
            self.free.extend(self.slots..all);
            self.slots = all;
            self.dirty = true;
        }
        let n = random_below(self.free.len())?;
        let n = self.free.swap_remove(n);
        if self.write(Self::at(n), &slot_bytes(h, data)).is_err() {
            self.unwiped.push(n);
            return Ok(None);
        }
        Ok(Some(n))
    }

    /// Writes the record anew. The new one first: there is always one that
    /// can be read. If the disk is full, it holds until the next start.
    /// Returns whether it is on the disk.
    fn save_record(&mut self) -> Result<bool, CoreError> {
        let h = Head {
            kind: RECORD,
            part: 0,
            parts: 1,
            to: PublicKey([0; 32]),
            id: Hash::ZERO,
            day: 0,
            n: self.record_at.0.wrapping_add(1),
        };
        let data = self.record.bytes();
        if let Some(n) = self.place(&h, &data)? {
            let old = std::mem::replace(&mut self.record_at, (h.n, Some(n)));
            let saved = self.sync();
            if saved {
                self.wipe(&old.1.into_iter().collect::<Vec<_>>());
            } else {
                self.unwiped.extend(old.1);
            }
            return Ok(saved);
        }
        Ok(false)
    }

    /// Whether [`Shelf::sync`] has something to do.
    #[cfg(test)]
    pub(crate) fn unsaved(&self) -> bool {
        self.dirty
    }

    /// Everything so far is on the disk if this returns true. If not, what
    /// was taken since the last time isn't here any more: after a failure
    /// nobody can tell what is on the disk, and the next try succeeds
    /// without it. Whoever handed it over gets no answer and does it again.
    pub(crate) fn sync(&mut self) -> bool {
        if !self.dirty {
            return true;
        }
        let done = self.file.sync_data().is_ok();
        #[cfg(test)]
        let done = done && !std::mem::take(&mut self.sync_fails);
        let fresh = std::mem::take(&mut self.fresh);
        let wiped = std::mem::take(&mut self.wiped);
        if done {
            self.dirty = false;
            return true;
        }
        for (to, id) in fresh {
            self.remove(&to, &id);
        }
        // Wiped once more by the next sweep, unless something is there now.
        let again: BTreeSet<u32> = wiped.into_iter().collect();
        self.free.retain(|n| !again.contains(n));
        let used: BTreeSet<u32> = self.in_use().collect();
        self.unwiped.extend(again.difference(&used));
        false
    }

    /// The slots with something in them.
    fn in_use(&self) -> impl Iterator<Item = u32> + '_ {
        let all = self.waiting.values().flat_map(|w| w.values());
        all.flat_map(|w| w.slots.iter().copied().chain(w.way))
            .chain(self.missed.values().map(|(_, n, _)| *n))
            .chain(self.record_at.1)
    }

    /// Whether the file had to be set aside when it was opened, and how
    /// many slots made no sense.
    pub(crate) fn damage(&self) -> (bool, usize) {
        (self.aside, self.nonsense)
    }

    /// Takes an envelope. It may be confirmed after [`Shelf::sync`], with
    /// the receipt that this returns. `None`: there is no room on the disk.
    pub(crate) fn put(
        &mut self,
        to: PublicKey,
        id: EnvelopeId,
        envelope: &[u8],
    ) -> Result<Option<Receipt>, CoreError> {
        if self.waiting.get(&to).is_some_and(|w| w.contains_key(&id)) {
            return self.receipt().map(Some); // handed over twice
        }
        let day = self.record.day;
        let parts = envelope.chunks(DATA);
        let mut h = Head {
            kind: ENVELOPE,
            part: 0,
            parts: u8::try_from(parts.len()).unwrap_or(u8::MAX),
            to,
            id,
            day,
            n: 0,
        };
        let mut slots = Vec::new();
        for data in parts {
            match self.place(&h, data)? {
                Some(n) => slots.push(n),
                None => {
                    self.wipe(&slots);
                    return Ok(None);
                }
            }
            h.part += 1;
        }
        self.taken += 1;
        if self.note_run().is_err() {
            self.taken -= 1;
            self.wipe(&slots);
            return Ok(None);
        }
        let way = None;
        self.waits_now(to, id, Waits { slots, day, way });
        self.fresh.push((to, id));
        self.receipt().map(Some)
    }

    fn note_run(&mut self) -> std::io::Result<()> {
        let day = self.record.day;
        let row = self.runs.iter().find(|(_, r)| r.run == self.run);
        let (n, since) = match row {
            Some((n, r)) => (*n, r.since),
            None => {
                let free = (0..MAX_RUNS).find(|n| !self.runs.contains_key(n));
                let oldest = self.runs.iter().min_by_key(|(_, r)| (r.day, r.since));
                (free.or(oldest.map(|(n, _)| *n)).unwrap_or(0), day)
            }
        };
        let (run, last) = (self.run, self.taken);
        let row = RunRow {
            run,
            last,
            day,
            since,
        };
        let at = SeekFrom::Start((MAGIC.len() + n * RUN) as u64);
        self.write(at, &row.bytes())?;
        self.runs.insert(n, row);
        Ok(())
    }

    /// A receipt for what was taken last. Every one looks different, and
    /// they are all as long.
    pub(crate) fn receipt(&self) -> Result<Receipt, CoreError> {
        let nonce: [u8; 24] = random()?;
        let mut said = self.run.to_vec();
        said.extend_from_slice(&self.taken.to_le_bytes());
        let sealed = aead::seal_x(&self.record.key, &nonce, b"", &said);
        let mut out = [0; 64];
        out[..24].copy_from_slice(&nonce);
        // 16 + 8 bytes and the tag.
        out[24..].copy_from_slice(&sealed.map_err(|_| CoreError::NoRandomness)?);
        Ok(out)
    }

    /// Whether this file knows of what `receipt` was given for. If not, it
    /// was put back from a backup since.
    pub(crate) fn knows(&self, receipt: &Receipt) -> bool {
        let (nonce, sealed) = receipt.split_at(24);
        let Ok(said) = aead::open_x(&self.record.key, &array(nonce), b"", sealed) else {
            return false;
        };
        let (run, n) = said.split_at(16);
        let n = u64::from_le_bytes(array(n));
        let mut runs = self.runs.values();
        runs.any(|r| r.run == *run && n <= r.last)
    }

    /// This run.
    pub(crate) fn run(&self) -> Run {
        self.run
    }

    /// What waits for `to`, in no order.
    pub(crate) fn waits(&self, to: &PublicKey) -> impl Iterator<Item = &EnvelopeId> {
        self.waiting.get(to).into_iter().flat_map(|w| w.keys())
    }

    /// Slots in use for `to`.
    pub(crate) fn used_by(&self, to: &PublicKey) -> usize {
        self.used.get(to).copied().unwrap_or(0)
    }

    /// Slots in use for everybody.
    pub(crate) fn used(&self) -> usize {
        self.all
    }

    /// An envelope, and its way if it has one. One that can't be read any
    /// more is wiped and counted as missed.
    #[allow(clippy::type_complexity)]
    pub(crate) fn get(
        &mut self,
        to: &PublicKey,
        id: &EnvelopeId,
    ) -> Result<Option<(Vec<u8>, Option<Way>)>, CoreError> {
        let Some(w) = self.waiting.get(to).and_then(|w| w.get(id)).cloned() else {
            return Ok(None);
        };
        let mut all = Vec::with_capacity(w.slots.len() * DATA);
        let mut b = vec![0; SLOT];
        for n in &w.slots {
            if self.read_at(*n, &mut b).is_ok() {
                all.extend_from_slice(&b[HEAD..]);
            }
        }
        if hash_blake3(&all) != *id {
            self.add_missed(to, 1)?;
            self.remove(to, id);
            return Ok(None);
        }
        let read = w.way.filter(|n| self.read_at(*n, &mut b).is_ok());
        let data = read.and_then(|_| read_slot(&b)?.1);
        let way = data.and_then(|d| Way::read(&mut Dec::new(d)).ok());
        Ok(Some((all, way.or_else(|| self.way_soon(id)))))
    }

    /// The way of an envelope in a tree that isn't all written down yet.
    pub(crate) fn way_soon(&self, id: &EnvelopeId) -> Option<Way> {
        self.building.as_ref()?.tree.way(id)
    }

    /// Wipes an envelope. True if it was there.
    pub(crate) fn remove(&mut self, to: &PublicKey, id: &EnvelopeId) -> bool {
        let Some(all) = self.waiting.get_mut(to) else {
            return false;
        };
        let Some(w) = all.remove(id) else {
            return false;
        };
        if all.is_empty() {
            self.waiting.remove(to);
        }
        let left = self.used_by(to) - w.slots.len();
        self.used.insert(*to, left);
        self.used.retain(|_, n| *n > 0);
        self.all -= w.slots.len();
        self.wipe(&w.slots);
        self.wipe(&w.way.into_iter().collect::<Vec<_>>());
        true
    }

    /// The heads at the last [`Shelf::now_at`]. `Some` of nothing if there
    /// were too many to note: then nobody can tell who was there.
    pub(crate) fn was_at(&self) -> Option<&[EntryId]> {
        self.record.heads.as_deref()
    }

    /// The root that the next statement has to carry.
    pub(crate) fn root(&self) -> Option<Hash> {
        self.record.root
    }

    /// A statement carries it, and is on the disk.
    pub(crate) fn root_is_stated(&mut self) -> Result<(), CoreError> {
        self.record.root = None;
        #[cfg(test)]
        if self.root_stays {
            return Ok(());
        }
        self.save_record()?;
        Ok(())
    }

    /// The membership log has `heads` now. `lost`: somebody or some device
    /// was put out since the last time. Then what waits, here and in memory
    /// (`copies`), is put into a tree. It is returned once all its ways are
    /// written down: see [`Shelf::go_on`].
    ///
    /// One statement can only carry one root. Nothing new is here if the last
    /// one isn't stated yet: until then nothing is taken (`desk.rs`).
    pub(crate) fn now_at(
        &mut self,
        heads: &[EntryId],
        lost: bool,
        copies: &[EnvelopeId],
    ) -> Result<Option<Tree>, CoreError> {
        if let Some(b) = &mut self.building {
            b.heads = heads.to_vec();
            return Ok(None);
        }
        if lost && self.record.root.is_none() {
            let boxes = self.waiting.iter();
            let new = boxes.flat_map(|(to, w)| {
                let new = w.iter().filter(|(_, w)| w.way.is_none());
                new.map(|(id, _)| (*to, *id))
            });
            let left: Vec<(PublicKey, EnvelopeId)> = new.collect();
            let mut all: Vec<EnvelopeId> = left.iter().map(|(_, id)| *id).collect();
            all.extend(copies);
            if !all.is_empty() {
                let tree = Tree::new(&random()?, &all);
                let heads = heads.to_vec();
                let tries = 0;
                self.building = Some(Building {
                    tree,
                    left,
                    heads,
                    tries,
                });
                return self.go_on();
            }
        }
        self.record.heads = Some(heads.to_vec());
        self.save_record()?;
        Ok(None)
    }

    /// Whether the ways of a tree are still being written down.
    pub(crate) fn is_building(&self) -> bool {
        self.building.is_some()
    }

    /// Writes down some more ways, once per tick, so that the server never
    /// stands still for long. The root and the heads are noted last: if the
    /// server stops before that, it makes the whole tree anew. Until then
    /// nobody has seen the root.
    pub(crate) fn go_on(&mut self) -> Result<Option<Tree>, CoreError> {
        let Some(mut b) = self.building.take() else {
            return Ok(None);
        };
        let n = self.record.trees + 1;
        let rest = b.left.split_off(b.left.len().min(PIECE));
        let mut piece = std::mem::replace(&mut b.left, rest).into_iter();
        while let Some((to, id)) = piece.next() {
            // It may have been fetched meanwhile.
            let here = self.waiting.get(&to).is_some_and(|w| w.contains_key(&id));
            let Some(way) = b.tree.way(&id).filter(|_| here) else {
                continue;
            };
            let mut e = Enc::new();
            way.write(&mut e);
            let h = Head {
                kind: WAY,
                part: 0,
                parts: 1,
                to,
                id,
                day: 0,
                n,
            };
            let at = self.place(&h, &e.into_bytes())?;
            if at.is_none() && b.tries < PATIENCE {
                // The disk is full, perhaps only for a moment. As long as it
                // is being made, it has its way from memory.
                b.left.push((to, id));
                b.left.extend(piece);
                b.tries += 1;
                self.building = Some(b);
                return Ok(None);
            }
            if let Some(w) = self.waiting.get_mut(&to).and_then(|w| w.get_mut(&id)) {
                w.way = at;
            }
        }
        if !b.left.is_empty() {
            self.building = Some(b);
            return Ok(None);
        }
        self.record.trees = n;
        self.record.root = Some(b.tree.root());
        self.record.heads = Some(b.heads.clone());
        // A root that is stated has to be on the disk by then.
        if !self.save_record()? && b.tries < PATIENCE {
            self.record.trees -= 1;
            b.tries += 1;
            self.building = Some(b);
            return Ok(None);
        }
        Ok(Some(b.tree))
    }

    /// Every device, or person, for whom there is something.
    pub(crate) fn boxes(&self) -> BTreeSet<PublicKey> {
        let all = self.waiting.keys().chain(self.missed.keys());
        all.copied().collect()
    }

    /// How many `to` won't get if its mailbox is closed, those it wasn't
    /// told about yet included.
    pub(crate) fn count(&self, to: &PublicKey) -> u64 {
        self.waits(to).count() as u64 + self.missed(to).map_or(0, |m| m.1)
    }

    /// Keeps `most` slots of what waits for `to`, the oldest, and counts the
    /// others as missed.
    pub(crate) fn trim(&mut self, to: &PublicKey, most: usize) -> Result<(), CoreError> {
        let mut left = most;
        let all = self.waiting.get(to).into_iter().flatten();
        let mut all: Vec<(u32, EnvelopeId, usize)> =
            all.map(|(id, w)| (w.day, *id, w.slots.len())).collect();
        all.sort_unstable();
        all.retain(|(_, _, n)| {
            let fits = left >= *n;
            left = if fits { left - n } else { 0 };
            !fits
        });
        self.add_missed(to, all.len() as u64)?;
        for (_, id, _) in all {
            self.remove(to, &id);
        }
        Ok(())
    }

    /// Wipes the mailbox of `to`.
    pub(crate) fn close(&mut self, to: &PublicKey) -> Result<(), CoreError> {
        let all: Vec<EnvelopeId> = self.waits(to).copied().collect();
        for id in all {
            self.remove(to, &id);
        }
        self.set_missed(to, Hash::ZERO, 0)
    }

    /// The date by the clock, when a day may have passed.
    pub(crate) fn date_is(&mut self, date: u32) -> Result<(), CoreError> {
        if date > self.record.date {
            self.record.day += 1;
        }
        self.record.date = date;
        self.save_record()?;
        Ok(())
    }

    /// The date at the last [`Shelf::date_is`].
    pub(crate) fn date(&self) -> u32 {
        self.record.date
    }

    /// Lets go of what has waited for too long, and counts it. Wipes what
    /// couldn't be wiped before.
    pub(crate) fn sweep(&mut self) -> Result<(), CoreError> {
        let unwiped = std::mem::take(&mut self.unwiped);
        self.wipe(&unwiped);
        let today = self.record.day;
        let late = |day: u32| today > day.saturating_add(KEEP_DAYS);
        let mut gone: BTreeMap<PublicKey, Vec<EnvelopeId>> = BTreeMap::new();
        for (to, w) in &self.waiting {
            for (id, _) in w.iter().filter(|(_, w)| late(w.day)) {
                gone.entry(*to).or_default().push(*id);
            }
        }
        for (to, ids) in gone {
            // First: if it stops in between, some count twice, but none is
            // gone without a word.
            self.add_missed(&to, ids.len() as u64)?;
            for id in ids {
                self.remove(&to, &id);
            }
        }
        Ok(())
    }

    /// How many envelopes for `to` are gone, since it last said that it
    /// knows, and the name of that count.
    pub(crate) fn missed(&self, to: &PublicKey) -> Option<(Hash, u64)> {
        self.missed.get(to).map(|(n, _, tally)| (*tally, *n))
    }

    /// `to` won't get `count` more.
    pub(crate) fn add_missed(&mut self, to: &PublicKey, count: u64) -> Result<(), CoreError> {
        if count == 0 {
            return Ok(());
        }
        let (tally, before) = match self.missed(to) {
            Some(m) => m,
            None => (Hash(random()?), 0),
        };
        self.set_missed(to, tally, before + count)
    }

    /// `to` has noted `count` of them. If it is more by now, it is told the
    /// new number under the same name, and takes the difference.
    pub(crate) fn told_missed(
        &mut self,
        to: &PublicKey,
        tally: &Hash,
        count: u64,
    ) -> Result<(), CoreError> {
        match self.missed(to) {
            Some(m) if m == (*tally, count) => self.set_missed(to, *tally, 0),
            _ => Ok(()),
        }
    }

    fn set_missed(&mut self, to: &PublicKey, tally: Hash, count: u64) -> Result<(), CoreError> {
        let old = self.missed.remove(to).map(|(_, n, _)| n);
        if count > 0 {
            let h = Head {
                kind: MISSED,
                part: 0,
                parts: 1,
                to: *to,
                id: tally,
                day: self.record.day,
                n: 0,
            };
            // On a full disk it is at least remembered until the next start.
            let n = self.place(&h, &count.to_le_bytes())?;
            self.missed
                .insert(*to, (count, n.unwrap_or(u32::MAX), tally));
            self.sync();
        }
        let old = old.into_iter().filter(|n| *n != u32::MAX);
        self.wipe(&old.collect::<Vec<_>>());
        Ok(())
    }
}

/// One of everything that is in the file (`tests/golden.rs`).
#[cfg(test)]
pub(crate) fn samples() -> Vec<(&'static str, Vec<u8>)> {
    let h = Head {
        kind: ENVELOPE,
        part: 0,
        parts: 1,
        to: PublicKey([3; 32]),
        id: Hash([4; 32]),
        day: 5,
        n: 0,
    };
    let row = RunRow {
        run: [1; 16],
        last: 2,
        day: 3,
        since: 1,
    };
    let record = Record {
        heads: Some(vec![Hash([1; 32])]),
        trees: 2,
        root: Some(Hash([3; 32])),
        day: 4,
        date: 20_000,
        key: [5; 32],
    };
    vec![
        ("server_slot", slot_bytes(&h, &[7; DATA])[..HEAD].to_vec()),
        ("server_run", row.bytes()),
        ("server_record", record.bytes()),
    ]
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn envelope(n: u8, len: usize) -> (EnvelopeId, Vec<u8>) {
        let mut e: Vec<u8> = (0..len).map(|i| (i % 251) as u8 | 1).collect();
        e[0] = n;
        (hash_blake3(&e), e)
    }

    const BOB: PublicKey = PublicKey([7; 32]);

    fn days(s: &mut Shelf, n: u32) {
        for _ in 0..n {
            s.date_is(s.date() + 1).unwrap();
        }
        s.sweep().unwrap();
    }

    /// The kinds of all slots in use.
    fn kinds(dir: &Path) -> Vec<u8> {
        let b = std::fs::read(dir.join(FILE)).unwrap();
        let mut k: Vec<u8> = b[BASE..].chunks(SLOT).map(|s| s[0]).collect();
        k.retain(|k| *k != 0);
        k.sort_unstable();
        k
    }

    #[test]
    fn what_was_put_is_there_after_a_restart_and_gone_once_removed() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = Shelf::open(dir.path()).unwrap();
        let all: Vec<_> = (0..100)
            .map(|n| envelope(n, super::super::SIZES[usize::from(n) % 5]))
            .collect();
        let mut receipts = Vec::new();
        for (id, e) in &all {
            receipts.push(s.put(BOB, *id, e).unwrap().unwrap());
            s.put(BOB, *id, e).unwrap();
        }
        assert!(s.sync());
        drop(s);
        let mut s = Shelf::open(dir.path()).unwrap();
        assert_eq!(s.waits(&BOB).count(), 100);
        assert_eq!(s.used(), 20 * (1 + 2 + 4 + 8 + 14));
        assert!(receipts.iter().all(|r| s.knows(r)));
        for (id, e) in &all {
            assert_eq!(s.get(&BOB, id).unwrap().unwrap().0, *e);
            assert!(s.remove(&BOB, id));
        }
        s.sync();
        assert_eq!((s.used(), s.used_by(&BOB)), (0, 0));
        let left = std::fs::read(dir.path().join(FILE)).unwrap();
        let used = left[BASE..].chunks(SLOT).filter(|s| s[0] != 0);
        assert_eq!(used.count(), 1, "the record");
        let zeros = left[BASE..].chunks(SLOT).filter(|s| s[0] == 0);
        assert!(zeros.flatten().all(|b| *b == 0), "nothing but zeros");
    }

    /// A receipt says nothing to anybody but the server, and shows what is
    /// missing after a backup was put back.
    #[test]
    fn a_receipt_shows_what_a_backup_lost() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        let mut s = Shelf::open(dir.path()).unwrap();
        let (a, e) = envelope(1, 2048);
        let first = s.put(BOB, a, &e).unwrap().unwrap();
        s.sync();
        let backup = std::fs::read(&path).unwrap();
        let (b, e) = envelope(2, 2048);
        let second = s.put(BOB, b, &e).unwrap().unwrap();
        assert_ne!(s.receipt().unwrap(), second, "each looks different");
        drop(s);
        let s = Shelf::open(dir.path()).unwrap();
        assert!(s.knows(&first) && s.knows(&second));
        drop(s);
        std::fs::write(&path, backup).unwrap();
        let s = Shelf::open(dir.path()).unwrap();
        assert!(s.knows(&first) && !s.knows(&second));
        assert!(!s.knows(&[5; 64]));
    }

    /// Wherever the power goes while an envelope is written, it is there as
    /// a whole or not at all, and the others are untouched.
    #[test]
    fn half_an_envelope_is_none() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        let mut s = Shelf::open(dir.path()).unwrap();
        let (first, e) = envelope(1, 2048);
        s.put(BOB, first, &e).unwrap();
        let before = std::fs::read(&path).unwrap();
        let (second, e) = envelope(2, 8192);
        s.put(BOB, second, &e).unwrap();
        drop(s);
        let after = std::fs::read(&path).unwrap();
        assert_eq!(before.len(), after.len());
        let changed: Vec<usize> = (BASE..after.len())
            .filter(|i| before[*i] != after[*i])
            .collect();
        for cut in changed.iter().step_by(97) {
            let mut torn = before.clone();
            torn[BASE..*cut].copy_from_slice(&after[BASE..*cut]);
            std::fs::write(&path, &torn).unwrap();
            let s = Shelf::open(dir.path()).unwrap();
            assert_eq!(s.waits(&BOB).collect::<Vec<_>>(), [&first], "{cut}");
        }
    }

    #[test]
    fn a_damaged_envelope_is_counted_and_the_others_stay() {
        for restart in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join(FILE);
            let mut s = Shelf::open(dir.path()).unwrap();
            let all: Vec<_> = (0..3).map(|n| envelope(n, 4096)).collect();
            for (id, e) in &all {
                s.put(BOB, *id, e).unwrap();
            }
            s.sync();
            let at = s.waiting[&BOB][&all[1].0].slots[1] as usize;
            let mut b = std::fs::read(&path).unwrap();
            b[BASE + at * SLOT + 500] ^= 1;
            std::fs::write(&path, b).unwrap();
            if restart {
                drop(s);
                s = Shelf::open(dir.path()).unwrap();
            }
            let got = all.iter().map(|(id, _)| s.get(&BOB, id).unwrap().is_some());
            assert_eq!(got.collect::<Vec<_>>(), [true, false, true]);
            assert_eq!(s.missed(&BOB).unwrap().1, 1);
            assert_eq!(s.used(), 4);
        }
    }

    #[test]
    fn a_full_disk_stops_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = Shelf::open(dir.path()).unwrap();
        let (a, e1) = envelope(1, 2048);
        s.put(BOB, a, &e1).unwrap().unwrap();
        s.disk_full = true;
        let (b, e2) = envelope(2, 8192);
        assert_eq!(s.put(BOB, b, &e2).unwrap(), None);
        s.now_at(&[Hash([1; 32])], true, &[]).unwrap();
        s.date_is(5).unwrap();
        s.sweep().unwrap();
        assert!(s.remove(&BOB, &a));
        assert_eq!(s.used(), 0);
        s.disk_full = false;
        s.sweep().unwrap();
        assert!(s.unwiped.is_empty(), "wiped later");
        assert!(s.put(BOB, b, &e2).unwrap().is_some());
        s.sync();
        drop(s);
        let s = Shelf::open(dir.path()).unwrap();
        assert_eq!(s.waits(&BOB).collect::<Vec<_>>(), [&b]);
    }

    #[test]
    fn what_waited_ninety_days_is_counted_and_gone() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = Shelf::open(dir.path()).unwrap();
        for n in 0..3 {
            let (id, e) = envelope(n, 2048);
            s.put(BOB, id, &e).unwrap();
            days(&mut s, 1);
        }
        days(&mut s, 87);
        assert_eq!((s.waits(&BOB).count(), s.missed(&BOB)), (3, None));
        days(&mut s, 2);
        assert_eq!(s.waits(&BOB).count(), 1);
        let (tally, n) = s.missed(&BOB).unwrap();
        assert_eq!(n, 2);
        drop(s);
        let mut s = Shelf::open(dir.path()).unwrap();
        assert_eq!(s.missed(&BOB), Some((tally, 2)));
        days(&mut s, 1);
        s.told_missed(&BOB, &tally, 2).unwrap();
        assert_eq!(s.missed(&BOB), Some((tally, 3)), "one more meanwhile");
        s.told_missed(&BOB, &tally, 3).unwrap();
        assert_eq!(s.missed(&BOB), None);
    }

    /// The date may be anything. A day is a day.
    #[test]
    fn a_jump_of_the_clock_is_one_day_at_most() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = Shelf::open(dir.path()).unwrap();
        s.date_is(20_000).unwrap();
        let (id, e) = envelope(1, 2048);
        s.put(BOB, id, &e).unwrap();
        let day = s.record.day;
        for (date, then) in [(20_400, 1), (0, 1), (20_000, 2), (19_999, 2), (20_000, 3)] {
            s.date_is(date).unwrap();
            s.sweep().unwrap();
            assert_eq!(s.record.day, day + then);
        }
        assert_eq!(s.waits(&BOB).count(), 1);
    }

    #[test]
    fn a_tree_is_made_when_somebody_is_put_out_and_only_then() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = Shelf::open(dir.path()).unwrap();
        let (h1, h2) = (Hash([1; 32]), Hash([2; 32]));
        s.now_at(&[h1], false, &[]).unwrap();
        let (a, e) = envelope(1, 28672);
        s.put(BOB, a, &e).unwrap();
        s.now_at(&[h2], false, &[]).unwrap();
        assert_eq!(s.root(), None);
        assert_eq!(s.get(&BOB, &a).unwrap().unwrap().1, None);
        let copy = Hash([9; 32]);
        let ways = s.now_at(&[h1], true, &[copy]).unwrap().unwrap();
        let root = s.root().unwrap();
        assert_eq!(ways.way(&copy).unwrap().root(&copy), root);
        // One more removal before that was stated: what came since waits
        // for the next tree.
        let (b, e) = envelope(2, 2048);
        s.put(BOB, b, &e).unwrap();
        s.now_at(&[h2], true, &[]).unwrap();
        assert_eq!(s.root(), Some(root));
        drop(s);
        let mut s = Shelf::open(dir.path()).unwrap();
        assert_eq!((s.root(), s.was_at()), (Some(root), Some(&[h2][..])));
        let way = |s: &mut Shelf, id| s.get(&BOB, id).unwrap().unwrap().1;
        assert_eq!(way(&mut s, &a).unwrap().root(&a), root);
        assert_eq!(way(&mut s, &b), None);
        s.root_is_stated().unwrap();
        assert_eq!(s.root(), None);
        s.now_at(&[h1], true, &[]).unwrap();
        let second = s.root().unwrap();
        assert_eq!(way(&mut s, &a).unwrap().root(&a), root, "it keeps its own");
        assert_eq!(way(&mut s, &b).unwrap().root(&b), second);
        for id in [a, b] {
            s.remove(&BOB, &id);
        }
        assert_eq!(kinds(dir.path()), [RECORD]);
    }

    /// The server stops after the ways are written and before the root is.
    #[test]
    fn ways_without_a_root_are_made_anew() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        let mut s = Shelf::open(dir.path()).unwrap();
        s.now_at(&[Hash([1; 32])], false, &[]).unwrap();
        let (a, e) = envelope(1, 2048);
        s.put(BOB, a, &e).unwrap();
        let before = std::fs::read(&path).unwrap();
        s.now_at(&[Hash([2; 32])], true, &[]).unwrap();
        drop(s);
        let mut torn = std::fs::read(&path).unwrap();
        for (n, slot) in before[BASE..].chunks(SLOT).enumerate() {
            if slot[0] == RECORD {
                torn[BASE + n * SLOT..][..SLOT].copy_from_slice(slot);
            }
        }
        for slot in torn[BASE..].chunks_mut(SLOT) {
            if slot[0] == RECORD && !before[BASE..].chunks(SLOT).any(|b| b == slot) {
                slot.fill(0);
            }
        }
        std::fs::write(&path, torn).unwrap();
        let mut s = Shelf::open(dir.path()).unwrap();
        assert_eq!(s.was_at(), Some(&[Hash([1; 32])][..]));
        assert_eq!(s.get(&BOB, &a).unwrap().unwrap().1, None);
        s.now_at(&[Hash([2; 32])], true, &[]).unwrap();
        let root = s.root().unwrap();
        assert_eq!(s.get(&BOB, &a).unwrap().unwrap().1.unwrap().root(&a), root);
    }

    #[test]
    fn too_many_heads_are_noted_as_that() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = Shelf::open(dir.path()).unwrap();
        assert_eq!(s.was_at(), None);
        let many: Vec<Hash> = (0..100).map(|n| Hash([n; 32])).collect();
        s.now_at(&many, false, &[]).unwrap();
        drop(s);
        let s = Shelf::open(dir.path()).unwrap();
        assert_eq!(s.was_at(), Some(&[][..]));
    }
}
