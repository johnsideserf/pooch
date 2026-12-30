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
//! file   = "POOCHBX1"  run[400]  slot*
//! run    = run:16  last:u64  day:u32  day0:u32  check:16              48 bytes
//! slot   = kind:u8 part:u8 parts:u8 0  for:32  id:32  day:u32  state:u32
//!          check:16  data:2048                                      2140 bytes
//! kind   = 0 free / 1 envelope / 2 state / 3 missed
//! ```
//!
//! - **state**: the community between two removals (of a person or a
//!   device). `for` is empty, `state` its number, and `data` the heads of the
//!   membership log at its end. An envelope names the state it came in, so
//!   that its device can tell what was written before its author was put out
//!   from what somebody sends in their name afterwards.
//! - **missed**: how many envelopes for a device waited too long.
//! - **run**: see [`Runs`]. `last` counts all envelopes together.
//!
//! Every slot has a checksum. One that was half written when the power went
//! has a wrong one and is wiped at the next start; nobody was told that it
//! had been taken.

use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use pooch_crypto::{PublicKey, hash_blake3, random_bytes};
use pooch_store::StoreError;
use pooch_store::files::{Privacy, write_atomic};
use pooch_wire::codec::{Dec, Enc};
use pooch_wire::{EntryId, Hash};

use super::letter::{MAX_RUNS, Runs};
use super::{EnvelopeId, KEEP_DAYS};
use crate::error::CoreError;

/// File name in a host profile.
pub(crate) const FILE: &str = "mailbox.slots";

const MAGIC: &[u8; 8] = b"POOCHBX1";
const RUN: usize = 48;
const BASE: usize = MAGIC.len() + MAX_RUNS * RUN;
const HEAD: usize = 92;
/// Bytes of an envelope in one slot.
pub(crate) const DATA: usize = 2048;
const SLOT: usize = HEAD + DATA;
/// Slots in a new file.
const FIRST: u32 = 64;

const ENVELOPE: u8 = 1;
const STATE: u8 = 2;
const MISSED: u8 = 3;

/// One envelope that waits.
#[derive(Clone, Debug)]
struct Waits {
    slots: Vec<u32>,
    day: u32,
    state: u32,
}

/// The file, and what is in it.
#[derive(Debug)]
pub(crate) struct Shelf {
    path: PathBuf,
    file: File,
    slots: u32,
    free: Vec<u32>,
    waiting: BTreeMap<PublicKey, BTreeMap<EnvelopeId, Waits>>,
    /// How many, in which slot, and the name of the count.
    missed: BTreeMap<PublicKey, (u64, u32, Hash)>,
    states: BTreeMap<u32, (Vec<EntryId>, u32)>,
    state: u32,
    runs: BTreeMap<usize, RunRow>,
    run: [u8; 16],
    taken: u64,
    dirty: bool,
}

#[derive(Clone, Copy, Debug)]
struct RunRow {
    run: [u8; 16],
    last: u64,
    day: u32,
    since: u32,
}

/// What a slot's header says.
struct Head {
    kind: u8,
    part: u8,
    parts: u8,
    to: PublicKey,
    id: Hash,
    day: u32,
    state: u32,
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
    b.extend_from_slice(&h.state.to_le_bytes());
    let mut data = data.to_vec();
    data.resize(DATA, 0);
    let sum = check(&[&b, &data]);
    b.extend_from_slice(&sum);
    b.extend_from_slice(&data);
    b
}

fn read_slot(b: &[u8]) -> Option<(Head, &[u8])> {
    let (head, data) = b.split_at(HEAD);
    let (said, sum) = head.split_at(HEAD - 16);
    (check(&[said, data]) == sum).then_some((
        Head {
            kind: said[0],
            part: said[1],
            parts: said[2],
            to: PublicKey(array(&said[4..])),
            id: Hash(array(&said[36..])),
            day: u32::from_le_bytes(array(&said[68..])),
            state: u32::from_le_bytes(array(&said[72..])),
        },
        data,
    ))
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

fn random_below(n: usize) -> Result<usize, CoreError> {
    let r = random_bytes::<8>().map_err(|_| CoreError::NoRandomness)?;
    Ok((u64::from_le_bytes(r) % (n.max(1) as u64)) as usize)
}

impl Shelf {
    /// Opens the file in the profile folder `dir`, or makes it.
    pub(crate) fn open(dir: &Path) -> Result<Shelf, CoreError> {
        let path = dir.join(FILE);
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
        if !head.starts_with(MAGIC) {
            return Err(CoreError::corrupt(&path, "not a mailbox"));
        }
        let rows = head[MAGIC.len()..].chunks(RUN).enumerate();
        let runs = rows.filter_map(|(n, b)| Some((n, RunRow::read(b)?)));
        let run = random_bytes().map_err(|_| CoreError::NoRandomness)?;
        let mut s = Shelf {
            slots: u32::try_from((len - BASE as u64) / SLOT as u64).unwrap_or(u32::MAX),
            path: path.clone(),
            file,
            free: Vec::new(),
            waiting: BTreeMap::new(),
            missed: BTreeMap::new(),
            states: BTreeMap::new(),
            state: 0,
            runs: runs.collect(),
            run,
            taken: 0,
            dirty: false,
        };
        s.look()?;
        Ok(s)
    }

    /// Goes through all slots, and wipes what makes no sense.
    fn look(&mut self) -> Result<(), CoreError> {
        let mut bad = Vec::new();
        let mut found: BTreeMap<(PublicKey, EnvelopeId), (u8, Waits)> = BTreeMap::new();
        let mut b = vec![0; SLOT];
        for n in 0..self.slots {
            self.read_at(n, &mut b)?;
            if b.iter().all(|x| *x == 0) {
                self.free.push(n);
                continue;
            }
            let Some((h, data)) = read_slot(&b) else {
                bad.push(n);
                continue;
            };
            match h.kind {
                ENVELOPE => {
                    let of = found.entry((h.to, h.id)).or_insert((
                        h.parts,
                        Waits {
                            slots: vec![u32::MAX; usize::from(h.parts)],
                            day: h.day,
                            state: h.state,
                        },
                    ));
                    match of.1.slots.get_mut(usize::from(h.part)) {
                        Some(place) if *place == u32::MAX && of.0 == h.parts => *place = n,
                        _ => bad.push(n),
                    }
                }
                STATE => {
                    let mut d = Dec::new(data);
                    match d.list(|d| d.hash()) {
                        // Two with one number: it was being replaced.
                        Ok(_) if self.states.contains_key(&h.state) => bad.push(n),
                        Ok(heads) => {
                            self.states.insert(h.state, (heads, n));
                        }
                        Err(_) => bad.push(n),
                    }
                }
                MISSED => {
                    let count = u64::from_le_bytes(array(data));
                    let old = self.missed.insert(h.to, (count, n, h.id));
                    if let Some((_, old, _)) = old {
                        bad.push(old);
                    }
                }
                _ => bad.push(n),
            }
        }
        for ((to, id), (_, w)) in found {
            if w.slots.contains(&u32::MAX) {
                bad.extend(w.slots.iter().filter(|n| **n != u32::MAX));
            } else {
                self.waiting.entry(to).or_default().insert(id, w);
            }
        }
        self.state = self.states.keys().next_back().copied().unwrap_or(0);
        self.wipe(&bad)?;
        self.sync()
    }

    fn io(&self, doing: &'static str, source: std::io::Error) -> CoreError {
        CoreError::Store(StoreError::Io {
            path: self.path.clone(),
            doing,
            source,
        })
    }

    fn seek(&mut self, slot: u32) -> Result<(), CoreError> {
        let at = BASE as u64 + u64::from(slot) * SLOT as u64;
        let done = self.file.seek(SeekFrom::Start(at));
        done.map(|_| ()).map_err(|e| self.io("seek in", e))
    }

    fn read_at(&mut self, slot: u32, b: &mut [u8]) -> Result<(), CoreError> {
        self.seek(slot)?;
        self.file.read_exact(b).map_err(|e| self.io("read", e))
    }

    fn write_at(&mut self, slot: u32, b: &[u8]) -> Result<(), CoreError> {
        self.seek(slot)?;
        self.dirty = true;
        self.file.write_all(b).map_err(|e| self.io("write", e))
    }

    fn wipe(&mut self, slots: &[u32]) -> Result<(), CoreError> {
        for n in slots {
            self.write_at(*n, &vec![0; SLOT])?;
            self.free.push(*n);
        }
        Ok(())
    }

    /// A random free slot.
    fn place(&mut self) -> Result<u32, CoreError> {
        if self.free.is_empty() {
            let more = self.slots.max(FIRST);
            let all = self.slots + more;
            let len = BASE as u64 + u64::from(all) * SLOT as u64;
            self.file.set_len(len).map_err(|e| self.io("extend", e))?;
            self.free.extend(self.slots..all);
            self.slots = all;
            self.dirty = true;
        }
        let n = random_below(self.free.len())?;
        Ok(self.free.swap_remove(n))
    }

    /// Whether [`Shelf::sync`] has something to do.
    #[cfg(test)]
    pub(crate) fn unsaved(&self) -> bool {
        self.dirty
    }

    /// Everything so far is on the disk once this returns.
    pub(crate) fn sync(&mut self) -> Result<(), CoreError> {
        if std::mem::take(&mut self.dirty) {
            self.file.sync_data().map_err(|e| self.io("flush", e))?;
        }
        Ok(())
    }

    /// Takes an envelope. It may be confirmed after [`Shelf::sync`], with
    /// the number that this returns.
    pub(crate) fn put(
        &mut self,
        to: PublicKey,
        id: EnvelopeId,
        envelope: &[u8],
        day: u32,
    ) -> Result<u64, CoreError> {
        if self.waiting.get(&to).is_some_and(|w| w.contains_key(&id)) {
            return Ok(self.taken); // handed over twice
        }
        let parts = envelope.chunks(DATA);
        let mut h = Head {
            kind: ENVELOPE,
            part: 0,
            parts: u8::try_from(parts.len()).unwrap_or(u8::MAX),
            to,
            id,
            day,
            state: self.state,
        };
        let mut slots = Vec::new();
        for data in parts {
            let n = self.place()?;
            self.write_at(n, &slot_bytes(&h, data))?;
            slots.push(n);
            h.part += 1;
        }
        let state = self.state;
        let w = Waits { slots, day, state };
        self.waiting.entry(to).or_default().insert(id, w);
        self.taken += 1;
        self.note_run(day)?;
        Ok(self.taken)
    }

    fn note_run(&mut self, day: u32) -> Result<(), CoreError> {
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
        self.runs.insert(n, row);
        let at = (MAGIC.len() + n * RUN) as u64;
        self.dirty = true;
        self.file
            .seek(SeekFrom::Start(at))
            .and_then(|_| self.file.write_all(&row.bytes()))
            .map_err(|e| self.io("write", e))
    }

    /// Its runs, this one last.
    pub(crate) fn runs(&self) -> Runs {
        let earlier = self.runs.values().filter(|r| r.run != self.run);
        let mut all: Vec<_> = earlier.map(|r| (r.run, r.last)).collect();
        all.truncate(MAX_RUNS - 1);
        all.push((self.run, self.taken));
        Runs(all)
    }

    /// This run.
    pub(crate) fn run(&self) -> [u8; 16] {
        self.run
    }

    /// What waits for `to`, in no order.
    pub(crate) fn waits(&self, to: &PublicKey) -> impl Iterator<Item = &EnvelopeId> {
        self.waiting.get(to).into_iter().flat_map(|w| w.keys())
    }

    /// Slots in use for `to`.
    pub(crate) fn used_by(&self, to: &PublicKey) -> usize {
        let w = self.waiting.get(to).into_iter();
        w.flat_map(|w| w.values()).map(|w| w.slots.len()).sum()
    }

    /// An envelope, and the heads at the end of the state it came in: `None`
    /// if that is still the state now.
    #[allow(clippy::type_complexity)]
    pub(crate) fn get(
        &mut self,
        to: &PublicKey,
        id: &EnvelopeId,
    ) -> Result<Option<(Vec<u8>, Option<Vec<EntryId>>)>, CoreError> {
        let Some(w) = self.waiting.get(to).and_then(|w| w.get(id)).cloned() else {
            return Ok(None);
        };
        let mut all = Vec::with_capacity(w.slots.len() * DATA);
        let mut b = vec![0; SLOT];
        for n in &w.slots {
            self.read_at(*n, &mut b)?;
            all.extend_from_slice(&b[HEAD..]);
        }
        if hash_blake3(&all) != *id {
            return Err(CoreError::corrupt(&self.path, "an envelope changed"));
        }
        let past = self.states.get(&w.state).filter(|_| w.state != self.state);
        Ok(Some((all, past.map(|(heads, _)| heads.clone()))))
    }

    /// Wipes an envelope. True if it was there.
    pub(crate) fn remove(&mut self, to: &PublicKey, id: &EnvelopeId) -> Result<bool, CoreError> {
        let Some(all) = self.waiting.get_mut(to) else {
            return Ok(false);
        };
        let Some(w) = all.remove(id) else {
            return Ok(false);
        };
        if all.is_empty() {
            self.waiting.remove(to);
        }
        self.wipe(&w.slots)?;
        Ok(true)
    }

    /// The heads at the last [`Shelf::now_at`], if something waits.
    pub(crate) fn was_at(&self) -> Option<&[EntryId]> {
        self.states.get(&self.state).map(|(h, _)| h.as_slice())
    }

    /// The membership log has `heads` now. `lost`: somebody or some device
    /// was put out since the last time, so a new state begins.
    pub(crate) fn now_at(&mut self, heads: &[EntryId], lost: bool) -> Result<(), CoreError> {
        if lost && self.states.contains_key(&self.state) {
            self.state += 1;
        }
        let old = self.states.get(&self.state).map(|(_, n)| *n);
        let mut e = Enc::new();
        e.list(heads, |e, h| {
            e.hash(h);
        });
        let data = e.into_bytes();
        if data.len() > DATA {
            // Too many loose ends to note. What comes now is judged by what
            // holds when it is fetched.
            return Ok(());
        }
        let h = Head {
            kind: STATE,
            part: 0,
            parts: 1,
            to: PublicKey([0; 32]),
            id: Hash::ZERO,
            day: 0,
            state: self.state,
        };
        let n = self.place()?;
        self.write_at(n, &slot_bytes(&h, &data))?;
        self.states.insert(self.state, (heads.to_vec(), n));
        // The new one first: there is always one that can be read.
        self.sync()?;
        self.wipe(&old.into_iter().collect::<Vec<_>>())
    }

    /// Wipes the mailboxes of devices that `is_in` doesn't know.
    pub(crate) fn only(&mut self, is_in: impl Fn(&PublicKey) -> bool) -> Result<(), CoreError> {
        let mut all: Vec<PublicKey> = self.waiting.keys().copied().collect();
        all.extend(self.missed.keys());
        for to in all.into_iter().filter(|d| !is_in(d)) {
            let w = self.waiting.remove(&to).unwrap_or_default();
            for w in w.values() {
                self.wipe(&w.slots)?;
            }
            self.set_missed(&to, Hash::ZERO, 0, 0)?;
        }
        Ok(())
    }

    /// Lets go of what has waited for too long, and counts it.
    pub(crate) fn sweep(&mut self, today: u32) -> Result<(), CoreError> {
        let late = |day: u32| today > day.saturating_add(KEEP_DAYS);
        let all = self.waiting.iter().flat_map(|(to, w)| {
            let old = w.iter().filter(|(_, w)| late(w.day));
            old.map(|(id, _)| (*to, *id))
        });
        let mut gone: BTreeMap<PublicKey, u64> = BTreeMap::new();
        for (to, id) in all.collect::<Vec<_>>() {
            *gone.entry(to).or_default() += 1;
            self.remove(&to, &id)?;
        }
        for (to, count) in gone {
            let (tally, before) = match self.missed(&to) {
                Some(m) => m,
                None => (
                    Hash(random_bytes().map_err(|_| CoreError::NoRandomness)?),
                    0,
                ),
            };
            self.set_missed(&to, tally, before + count, today)?;
        }
        let used: std::collections::BTreeSet<u32> = self
            .waiting
            .values()
            .flat_map(|w| w.values())
            .map(|w| w.state)
            .chain([self.state])
            .collect();
        let old: Vec<u32> = self.states.keys().copied().collect();
        for s in old.into_iter().filter(|s| !used.contains(s)) {
            if let Some((_, n)) = self.states.remove(&s) {
                self.wipe(&[n])?;
            }
        }
        Ok(())
    }

    /// How many envelopes for `to` waited too long, since it last said that
    /// it knows, and the name of that count.
    pub(crate) fn missed(&self, to: &PublicKey) -> Option<(Hash, u64)> {
        self.missed.get(to).map(|(n, _, tally)| (*tally, *n))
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
            Some(m) if m == (*tally, count) => self.set_missed(to, *tally, 0, 0),
            _ => Ok(()),
        }
    }

    fn set_missed(
        &mut self,
        to: &PublicKey,
        tally: Hash,
        count: u64,
        day: u32,
    ) -> Result<(), CoreError> {
        let old = self.missed.remove(to).map(|(_, n, _)| n);
        if count > 0 {
            let h = Head {
                kind: MISSED,
                part: 0,
                parts: 1,
                to: *to,
                id: tally,
                day,
                state: 0,
            };
            let n = self.place()?;
            self.write_at(n, &slot_bytes(&h, &count.to_le_bytes()))?;
            self.missed.insert(*to, (count, n, tally));
        }
        self.wipe(&old.into_iter().collect::<Vec<_>>())
    }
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

    #[test]
    fn what_was_put_is_there_after_a_restart_and_gone_once_removed() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = Shelf::open(dir.path()).unwrap();
        let all: Vec<_> = (0..100)
            .map(|n| envelope(n, super::super::SIZES[usize::from(n) % 5]))
            .collect();
        for (id, e) in &all {
            s.put(BOB, *id, e, 20_000).unwrap();
            s.put(BOB, *id, e, 20_000).unwrap();
        }
        s.sync().unwrap();
        let run = s.run();
        drop(s);
        let mut s = Shelf::open(dir.path()).unwrap();
        assert_eq!(s.waits(&BOB).count(), 100);
        assert!(s.runs().know(&run, 100) && !s.runs().know(&run, 101));
        for (id, e) in &all {
            assert_eq!(s.get(&BOB, id).unwrap().unwrap().0, *e);
            assert!(s.remove(&BOB, id).unwrap());
        }
        s.sync().unwrap();
        let left = std::fs::read(dir.path().join(FILE)).unwrap();
        assert!(left[BASE..].iter().all(|b| *b == 0), "nothing but zeros");
    }

    /// Wherever the power goes while an envelope is written, it is there as
    /// a whole or not at all, and the others are untouched.
    #[test]
    fn half_an_envelope_is_none() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        let mut s = Shelf::open(dir.path()).unwrap();
        let (first, e) = envelope(1, 2048);
        s.put(BOB, first, &e, 20_000).unwrap();
        let before = std::fs::read(&path).unwrap();
        let (second, e) = envelope(2, 8192);
        s.put(BOB, second, &e, 20_000).unwrap();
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
    fn what_waited_ninety_days_is_counted_and_gone() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = Shelf::open(dir.path()).unwrap();
        for n in 0..3 {
            let (id, e) = envelope(n, 2048);
            s.put(BOB, id, &e, 20_000 + u32::from(n)).unwrap();
        }
        s.sweep(20_090).unwrap();
        assert_eq!((s.waits(&BOB).count(), s.missed(&BOB)), (3, None));
        s.sweep(20_091).unwrap();
        s.sweep(20_092).unwrap();
        assert_eq!(s.waits(&BOB).count(), 1);
        let (tally, n) = s.missed(&BOB).unwrap();
        assert_eq!(n, 2);
        drop(s);
        let mut s = Shelf::open(dir.path()).unwrap();
        assert_eq!(s.missed(&BOB), Some((tally, 2)));
        s.sweep(20_093).unwrap();
        s.told_missed(&BOB, &tally, 2).unwrap();
        assert_eq!(s.missed(&BOB), Some((tally, 3)), "one more meanwhile");
        s.told_missed(&BOB, &tally, 3).unwrap();
        assert_eq!(s.missed(&BOB), None);
    }

    #[test]
    fn an_envelope_remembers_the_state_it_came_in() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = Shelf::open(dir.path()).unwrap();
        let (h1, h2, h3) = (Hash([1; 32]), Hash([2; 32]), Hash([3; 32]));
        s.now_at(&[h1], false).unwrap();
        let (id, e) = envelope(1, 2048);
        s.put(BOB, id, &e, 20_000).unwrap();
        s.now_at(&[h2], false).unwrap();
        assert_eq!(s.get(&BOB, &id).unwrap().unwrap().1, None);
        s.now_at(&[h3], true).unwrap();
        s.sync().unwrap();
        drop(s);
        let mut s = Shelf::open(dir.path()).unwrap();
        assert_eq!(s.was_at(), Some(&[h3][..]));
        assert_eq!(s.get(&BOB, &id).unwrap().unwrap().1, Some(vec![h2]));
        s.remove(&BOB, &id).unwrap();
        s.sweep(20_000).unwrap();
        assert_eq!(s.states.len(), 1);
    }
}
