//! The file with your private messages, and the keys to what they say.
//!
//! What was deleted has to be gone from the disk. [`KvStore`] appends, so
//! the old text stays in the file until all of it is written anew. With
//! years of messages that is far too much for each deletion, and somebody
//! who takes back what they send over and over could keep a phone busy. So
//! each text is encrypted with **a key of its own**, which is in a second
//! file and is overwritten with zeros when the text goes. What is left of
//! the text is noise, until the first file is written anew some day.
//!
//! ```text
//! private/private.keys = "POOCHKY1"  done:u64le  key:32*   a place for each text
//! private/private.kv   : records (`kv.rs`). Of a text:
//!         value = place:u32le  XChaCha20-Poly1305(key, 0, name of the record, …)
//!         ~     = number:u64le  flushed:u64le              with every transaction
//! ```
//!
//! - A key is used once, so the nonce can be zero. A text that changes gets
//!   a new key, and the old one goes.
//! - **Writing:** the keys are on the disk before the texts are.
//! - **Deleting:** the key is overwritten as soon as the deletion is on the
//!   disk. If the computer stops in between, the next start does it: a key
//!   that belongs to no record is overwritten. A place is used again once
//!   the zeros are on the disk.
//! - After a write that failed nothing more is written. Whoever uses this
//!   opens it anew, and so knows what is really there ([`Vault::failed`]).
//!
//! ## Nothing is destroyed unless it is certain
//!
//! A key that is gone takes its text with it, for good. So before anything
//! is changed, both files have to fit together:
//!
//! - Transactions are numbered. Once one is on the disk, its number is noted
//!   beside the keys (`done`). If the messages end before it, something is
//!   missing that was there: it is damaged, or it is an older file. Only what
//!   is behind that is cut off, as it always was: that is how it looks when
//!   the computer stops while it writes. (The note is flushed within a
//!   second. If the power goes before that *and* the last record is damaged,
//!   that one is taken for interrupted, although somebody may have been told
//!   that it was saved.)
//! - Each transaction says which number was noted there when the keys were
//!   last flushed. If a smaller one is there, the keys are the older file.
//! - Each text has a place of its own, and that is there.
//!
//! Otherwise neither file is touched, and private messages stay closed until
//! somebody starts anew ([`Vault::start_anew`]). That puts both aside and goes on with what can
//! still be read.
//!
//! Two files from the same earlier moment can't be told from the newest.
//!
//! As with every file, what the disk itself keeps of overwritten places,
//! and copies of the folder, are out of reach. Nobody is protected by this
//! from somebody who has both files: they are as readable as before.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use pooch_crypto::{aead, random_bytes};
use pooch_store::files::{
    Privacy, PrivacyCheck, check_private, create_dir_private, make_private, read_what_can,
    sync_dir, write_atomic,
};
use pooch_store::{End, KvOp, KvStore, StoreError, Value, salvage};

use crate::error::CoreError;

/// Both are in this folder of a member profile, so that they can be put
/// aside in one step.
const DIR: &str = "private";
/// The keys, in a member profile.
#[cfg(test)]
pub const KEYS: &str = "private/private.keys";
/// The records.
#[cfg(test)]
pub const FILE: &str = "private/private.kv";
/// What is put together to take their place.
const NEW: &str = "private.new";
/// The same as long as it isn't whole.
const HALF: &str = "private.half";
/// Where they are put aside, with a number.
const ASIDE: &str = "private.damaged";

const MAGIC: &[u8; 8] = b"POOCHKY1";
/// Where the keys begin.
const HEAD: usize = MAGIC.len() + 8;
const KEY: usize = 32;
/// The name of the record with the number of the last transaction. When the
/// file is written anew, the records go into it in the order of their names,
/// in several pieces. This one has to be in the last, or nobody would notice
/// that the last is missing.
const LAST: &[u8] = b"~";
/// Changes if an app from before would take the records for damaged.
const VERSION: u8 = 1;
/// Records with a text in them, by how their names begin.
const TEXTS: [&[u8]; 5] = [b"l/", b"o/", b"w/", b"x/", b"q/"];
/// So many records go into one transaction when it starts anew.
const AT_ONCE: usize = 500;
/// And so many bytes into one record when the file is written anew: one
/// wrong byte costs so much at most.
const PIECE: usize = 64 << 10;

/// Why private messages are closed on this device. In no case was anything
/// deleted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrivateTrouble {
    /// The files are damaged, or one is missing or from another day.
    Damaged,
    /// A newer version has written them.
    Newer,
    /// The disk doesn't let anybody read or write them at the moment. It is
    /// tried again and again.
    Disk,
}

pub(crate) fn is_text(name: &[u8]) -> bool {
    TEXTS.iter().any(|t| name.starts_with(t))
}

fn slot_of(value: &[u8]) -> Option<u32> {
    value.first_chunk().map(|b| u32::from_le_bytes(*b))
}

/// Two numbers of 8 bytes.
fn pair(b: &[u8]) -> Option<(u64, u64)> {
    let (a, b) = b.split_first_chunk()?;
    let b: [u8; 8] = b.try_into().ok()?;
    Some((u64::from_le_bytes(*a), u64::from_le_bytes(b)))
}

/// What is written for a text.
pub(crate) fn sealed(
    slot: u32,
    key: &[u8; KEY],
    name: &[u8],
    text: &[u8],
) -> Result<Vec<u8>, CoreError> {
    let sealed = aead::seal_x(key, &[0; 24], name, text);
    let sealed = sealed.map_err(|_| CoreError::NoRandomness)?;
    Ok([&slot.to_le_bytes()[..], &sealed].concat())
}

/// The text in a record, with the file of the keys. `None` if its key is
/// gone, or one of them was changed.
pub(crate) fn text_of(keys: &[u8], name: &[u8], value: &[u8]) -> Option<Vec<u8>> {
    let at = HEAD + slot_of(value)? as usize * KEY;
    let key = keys.get(at..)?.first_chunk::<KEY>()?;
    aead::open_x(key, &[0; 24], name, value.get(4..)?).ok()
}

/// Whether there is anything but zeros.
fn used(k: &[u8]) -> bool {
    k.iter().any(|b| *b != 0)
}

fn place(slot: u32) -> u64 {
    (HEAD + slot as usize * KEY) as u64
}

/// One change in a transaction.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Op {
    /// Sets a record.
    Put(Vec<u8>, Vec<u8>),
    /// Removes one.
    Delete(Vec<u8>),
}

/// The name of a record and its text, if that can still be read.
pub(crate) type Text = (Vec<u8>, Option<Vec<u8>>);

/// The two files.
pub(crate) struct Vault {
    /// `None` as long as private messages are off ([`super::switch`]): then
    /// there is no file either. Or if there is trouble with them.
    files: Option<(KvStore, File)>,
    trouble: Option<PrivateTrouble>,
    path: PathBuf,
    /// The last transaction, the number that is noted beside the keys, and
    /// the one that was noted there when they were last flushed for a text.
    number: u64,
    done: u64,
    flushed: u64,
    slots: u32,
    free: Vec<u32>,
    /// To be overwritten as soon as the disk lets us.
    unwiped: Vec<u32>,
    /// Overwritten, and perhaps not on the disk yet.
    wiped: Vec<u32>,
    /// Something was written beside the keys that may not be on the disk yet.
    dirty: bool,
    /// The last flush failed: what was noted may not be there.
    unnoted: bool,
    failed: bool,
    /// Writes fail (tests).
    #[cfg(test)]
    pub(crate) disk_full: bool,
    /// Flushing the keys fails once (tests).
    #[cfg(test)]
    sync_fails: bool,
}

/// What these tests break on this thread.
#[cfg(test)]
pub(crate) mod broken {
    use std::cell::{Cell, RefCell};
    use std::ops::Range;

    thread_local! {
        /// The messages can't be flushed when they are opened.
        pub(crate) static FLUSH: Cell<bool> = const { Cell::new(false) };
        /// So often files were opened.
        pub(crate) static OPENED: Cell<u32> = const { Cell::new(0) };
        /// This part of this file can't be read.
        pub(crate) static UNREADABLE: RefCell<Option<(&'static str, Range<u64>)>> =
            const { RefCell::new(None) };
        /// Starting anew stops before this step.
        pub(crate) static STEP: Cell<Option<u8>> = const { Cell::new(None) };
    }
}

/// Goes on with starting anew, unless a test stops it here.
fn step(_n: u8) -> Result<(), CoreError> {
    #[cfg(test)]
    if broken::STEP.get() == Some(_n) {
        return Err(CoreError::SimulatedCrash("starting anew"));
    }
    Ok(())
}

fn io<'a>(path: &'a Path, doing: &'static str) -> impl Fn(std::io::Error) -> CoreError + 'a {
    move |source| {
        let path = path.to_path_buf();
        CoreError::Store(StoreError::Io {
            path,
            doing,
            source,
        })
    }
}

const DAMAGED: CoreError = CoreError::Private(PrivateTrouble::Damaged);

/// Whether the disk let somebody open a file and couldn't read it. If that
/// stays so, the file is damaged: that is how a bad sector shows.
pub(crate) fn cant_read(e: &CoreError) -> bool {
    matches!(e, CoreError::Store(StoreError::Io { doing: "read", .. }))
}

/// Fails if a test wants that `path` can't be read.
fn readable(_path: &Path) -> Result<(), CoreError> {
    #[cfg(test)]
    if broken::UNREADABLE.with_borrow(|u| u.as_ref().is_some_and(|(n, _)| _path.ends_with(n))) {
        return Err(io(_path, "read")(std::io::ErrorKind::Other.into()));
    }
    Ok(())
}

/// All of a file, or nothing if it isn't there.
fn read_all(path: &Path) -> Result<Option<Vec<u8>>, CoreError> {
    readable(path)?;
    let mut all = Vec::new();
    match File::open(path) {
        Ok(mut f) => f.read_to_end(&mut all).map_err(io(path, "read"))?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(io(path, "open")(e)),
    };
    Ok(Some(all))
}

/// What can be read of it, and how many blocks can't.
fn read_some(path: &Path) -> Result<(Vec<u8>, usize), CoreError> {
    #[allow(unused_mut)]
    let (mut all, mut bad) = read_what_can(path)?;
    #[cfg(test)]
    if broken::UNREADABLE.with_borrow(|u| u.as_ref().is_some_and(|(n, _)| path.ends_with(n)))
        && let Some((_, r)) = broken::UNREADABLE.take()
    {
        // (The next one of that name is a new file.)
        all[r.start as usize..r.end as usize].fill(0);
        bad += 1;
    }
    Ok((all, bad))
}

/// Deletes a folder with both files. The keys are overwritten first.
fn destroy(folder: &Path) -> Result<(), CoreError> {
    if !folder.try_exists().map_err(io(folder, "look for"))? {
        return Ok(());
    }
    let path = folder.join("private.keys");
    if let Ok(mut f) = OpenOptions::new().write(true).open(&path) {
        let len = f.metadata().map_or(0, |m| m.len());
        let _ = std::io::copy(&mut std::io::repeat(0).take(len), &mut f);
        let _ = f.sync_data();
    }
    std::fs::remove_dir_all(folder).map_err(io(folder, "remove"))
}

impl Vault {
    /// One without files: `trouble` says why, or they are off.
    pub(crate) fn closed(trouble: Option<PrivateTrouble>) -> Vault {
        Vault {
            files: None,
            trouble,
            path: PathBuf::new(),
            number: 0,
            done: 0,
            flushed: 0,
            slots: 0,
            free: Vec::new(),
            unwiped: Vec::new(),
            wiped: Vec::new(),
            dirty: false,
            unnoted: false,
            failed: trouble == Some(PrivateTrouble::Disk),
            #[cfg(test)]
            disk_full: false,
            #[cfg(test)]
            sync_fails: false,
        }
    }

    /// Opens (or creates) both in a profile folder. If they don't fit
    /// together, neither is changed.
    pub(crate) fn open(dir: &Path) -> Result<Vault, CoreError> {
        if !super::switch::is_on() {
            return Ok(Vault::closed(None));
        }
        #[cfg(test)]
        broken::OPENED.set(broken::OPENED.get() + 1);
        let (now, new) = (dir.join(DIR), dir.join(NEW));
        destroy(&dir.join(HALF))?;
        let is_new = new.try_exists().map_err(io(&new, "look for"))?;
        if is_new && !now.try_exists().map_err(io(&now, "look for"))? {
            // It was stopped between the two steps of starting anew.
            std::fs::rename(&new, &now).map_err(io(&now, "replace"))?;
            sync_dir(dir)?;
            return Vault::open_in(&now);
        }
        let v = Vault::open_in(&now)?;
        if is_new {
            // It was stopped before that, and isn't needed any more.
            destroy(&new)?;
        }
        Ok(v)
    }

    fn open_in(folder: &Path) -> Result<Vault, CoreError> {
        let (file, path) = (folder.join("private.kv"), folder.join("private.keys"));
        let is_there = file.try_exists().map_err(io(&file, "look for"))?;
        let keys = read_all(&path)?;
        let done = match &keys {
            None => 0,
            Some(k) if !k.starts_with(MAGIC) || k.len() < HEAD => return Err(DAMAGED),
            Some(k) if !is_there && used(&k[MAGIC.len()..]) => return Err(DAMAGED),
            Some(k) => k[MAGIC.len()..]
                .first_chunk()
                .map_or(0, |b| u64::from_le_bytes(*b)),
        };
        create_dir_private(folder)?;
        if keys.is_none() && !is_there {
            let head = [&MAGIC[..], &[0; 8]].concat();
            write_atomic(&path, &head, Privacy::OwnerOnly)?;
        }
        let all = keys.as_deref().and_then(|k| k.get(HEAD..)).unwrap_or(&[]);
        let places = all.len() / KEY;
        let mut live: BTreeSet<u32> = BTreeSet::new();
        let (mut number, mut flushed) = (0, 0);
        let fits = |map: &BTreeMap<Vec<u8>, Value>, end: End| {
            if map.get(&b"v"[..]).is_some_and(|v| **v != [VERSION]) {
                return Err(CoreError::Private(PrivateTrouble::Newer));
            }
            if keys.is_none() && is_there {
                return Err(DAMAGED);
            }
            (number, flushed) = match map.get(LAST) {
                None => (0, 0),
                Some(g) => pair(g).ok_or(DAMAGED)?,
            };
            if matches!(end, End::Damaged | End::InPart) || number < done || done < flushed {
                return Err(DAMAGED);
            }
            for (_, v) in map.iter().filter(|(k, _)| is_text(k)) {
                let slot = slot_of(v).ok_or(DAMAGED)?;
                if slot as usize >= places || !live.insert(slot) {
                    return Err(DAMAGED);
                }
            }
            Ok(())
        };
        readable(&file)?;
        let (mut kv, _repair) = KvStore::open_if(&file, fits).map_err(|e| match e {
            CoreError::Store(StoreError::NotAPoochLog(_)) => DAMAGED,
            e => e,
        })?;
        if let Ok(PrivacyCheck::Exposed(_)) = check_private(&path) {
            make_private(&path)?;
        }
        let mut options = OpenOptions::new();
        options.read(true).write(true);
        let keys = options.open(&path).map_err(io(&path, "open"))?;
        // What was read may only be in the system's memory yet. A key goes
        // for good, so first that has to be certain.
        #[cfg(test)]
        if broken::FLUSH.get() {
            return Err(io(&file, "flush")(std::io::ErrorKind::Other.into()));
        }
        kv.flush()?;
        kv.in_pieces_of(PIECE);
        // (Half a key at the end, from a write that was cut off, is a place.)
        let all = all.chunks(KEY);
        let slots = u32::try_from(all.len()).unwrap_or(u32::MAX);
        let mut v = Vault::closed(None);
        v.files = Some((kv, keys));
        v.path = path;
        (v.number, v.done, v.flushed, v.slots) = (number, done, flushed, slots);
        for (n, key) in (0..slots).zip(all).filter(|(n, _)| !live.contains(n)) {
            let of = if used(key) {
                &mut v.unwiped
            } else {
                &mut v.free
            };
            of.push(n);
        }
        if number > done {
            // It stopped before that could be noted, or flushed.
            v.note();
        }
        v.tidy();
        Ok(v)
    }

    /// Notes beside the keys which transaction was the last. (If it can't be
    /// done now, the next one is.)
    fn note(&mut self) {
        let number = self.number;
        if self
            .write(MAGIC.len() as u64, &number.to_le_bytes())
            .is_ok()
        {
            self.done = number;
        }
    }

    /// Puts both files aside, where nobody touches them again, and starts
    /// with new ones. `choose` gets every record that can still be read of
    /// them, with what each text says, and how many texts are lost. It
    /// returns what to go on with.
    ///
    /// It can be stopped at any point: then either nothing has happened, or
    /// the next start ends it.
    pub(crate) fn start_anew(
        dir: &Path,
        choose: impl FnOnce(Vec<(Vec<u8>, Vec<u8>)>, u64) -> Vec<Op>,
    ) -> Result<Vault, CoreError> {
        let (now, new) = (dir.join(DIR), dir.join(NEW));
        let is_new = new.try_exists().map_err(io(&new, "look for"))?;
        if !now.try_exists().map_err(io(&now, "look for"))? {
            // An attempt before this one got as far as putting them aside:
            // what there is now is what it has put together.
            return if is_new {
                Vault::open(dir)
            } else {
                Err(DAMAGED)
            };
        }
        destroy(&new)?;
        let (file, path) = (now.join("private.kv"), now.join("private.keys"));
        let none = |p: &Path| Ok::<_, CoreError>(!p.try_exists().map_err(io(p, "look for"))?);
        if none(&file)? && none(&path)? {
            return Err(DAMAGED);
        }
        let (keys, bad_keys) = read_some(&path)?;
        let (records, bad) = read_some(&file)?;
        let (all, over) = salvage(&records);
        let all = all.into_iter();
        let all = all.filter(|(k, _)| k != b"v" && k != LAST);
        // Of a text whose record is gone the key is still there, unless it was
        // deleted.
        let places = keys.get(HEAD..).unwrap_or(&[]).as_chunks::<KEY>().0;
        let places = (0..).zip(places).filter(|(_, k)| used(&k[..]));
        let mut alone: BTreeSet<u32> = places.map(|(n, _)| n).collect();
        let (mut there, mut unread) = (Vec::new(), 0);
        for (k, v) in all {
            if !is_text(&k) {
                there.push((k, v.to_vec()));
            } else if let Some(text) = text_of(&keys, &k, &v) {
                slot_of(&v).map(|n| alone.remove(&n));
                there.push((k, text));
            } else {
                unread += 1;
            }
        }
        // (A record and a key that belong together can both be damaged: one
        // text is lost then, and not two.)
        let lost = unread.max(alone.len() as u64);
        // (Where neither can be read, nobody can tell how many.)
        let lost = lost.max(u64::from(bad + bad_keys > 0));
        let half = dir.join(HALF);
        destroy(&half)?;
        if let Err(e) = Vault::write_anew(&half, choose(there, lost)) {
            let _ = destroy(&half);
            return Err(e);
        }
        std::fs::rename(&half, &new).map_err(io(&new, "replace"))?;
        step(1)?;
        // If the keys are from an earlier day, they have some of texts that
        // were deleted since. Those go: what is put aside stays there.
        let gone = over.iter().filter(|(k, _)| is_text(k));
        let gone = gone.filter(|(k, v)| text_of(&keys, k, v).is_some());
        let gone: BTreeSet<u32> = gone.filter_map(|(_, v)| slot_of(v)).collect();
        if !gone.is_empty() {
            let mut options = OpenOptions::new();
            let mut of = options.write(true).open(&path).map_err(io(&path, "open"))?;
            for slot in gone {
                let at = of.seek(SeekFrom::Start(place(slot)));
                at.and_then(|_| of.write_all(&[0; KEY]))
                    .map_err(io(&path, "write"))?;
            }
            of.sync_data().map_err(io(&path, "flush"))?;
        }
        let free = |n: &u32| !dir.join(format!("{ASIDE}-{n}")).exists();
        let n = (1..).find(free).unwrap_or(1);
        let aside = dir.join(format!("{ASIDE}-{n}"));
        std::fs::rename(&now, &aside).map_err(io(&aside, "put aside"))?;
        sync_dir(dir)?;
        step(2)?;
        std::fs::rename(&new, &now).map_err(io(&now, "replace"))?;
        sync_dir(dir)?;
        Vault::open(dir)
    }

    /// Makes both files in `folder`, with `ops` in them.
    fn write_anew(folder: &Path, mut ops: Vec<Op>) -> Result<(), CoreError> {
        let mut v = Vault::open_in(folder)?;
        while !ops.is_empty() {
            let rest = ops.split_off(ops.len().min(AT_ONCE));
            v.commit(std::mem::replace(&mut ops, rest), false)?;
        }
        v.flush().map_err(io(&v.path, "flush"))?;
        if let Some((kv, _)) = &mut v.files {
            kv.compact()?;
        }
        step(0)
    }

    /// Whether a write failed, or they couldn't be opened. What is in memory
    /// may not be on the disk, and nothing more is written.
    pub(crate) fn failed(&self) -> bool {
        self.failed
    }

    /// Why nothing can be read or written here.
    pub(crate) fn trouble(&self) -> Option<PrivateTrouble> {
        let failed = self.failed.then_some(PrivateTrouble::Disk);
        self.trouble.or(failed)
    }

    /// The number of the last transaction.
    pub(crate) fn number(&self) -> u64 {
        self.number
    }

    /// Whether there are files.
    pub(crate) fn is_open(&self) -> bool {
        self.files.is_some()
    }

    /// A record without a text.
    pub(crate) fn get(&self, name: &[u8]) -> Option<&[u8]> {
        self.files.as_ref()?.0.get(name)
    }

    /// Records without a text.
    pub(crate) fn scan<'a>(
        &'a self,
        prefix: &'a [u8],
    ) -> impl Iterator<Item = (&'a [u8], &'a [u8])> {
        let files = self.files.iter();
        files.flat_map(|(kv, _)| kv.scan(prefix))
    }

    /// Records with a text. `None` for one that can't be read any more.
    pub(crate) fn texts(&self, prefix: &[u8]) -> Result<Vec<Text>, CoreError> {
        let Some((kv, keys)) = &self.files else {
            return Ok(Vec::new());
        };
        readable(&self.path)?;
        let mut file = keys;
        let mut all = Vec::new();
        let read = file.seek(SeekFrom::Start(0));
        read.and_then(|_| file.read_to_end(&mut all))
            .map_err(io(&self.path, "read"))?;
        let records = kv.scan(prefix);
        Ok(records
            .map(|(k, v)| (k.to_vec(), text_of(&all, k, v)))
            .collect())
    }

    fn write(&mut self, at: u64, bytes: &[u8]) -> std::io::Result<()> {
        #[cfg(test)]
        if self.disk_full {
            return Err(std::io::ErrorKind::StorageFull.into());
        }
        self.dirty = true;
        if let Some((_, keys)) = &mut self.files {
            keys.seek(SeekFrom::Start(at))?;
            keys.write_all(bytes)?;
        }
        Ok(())
    }

    /// Applies `ops` as one transaction. The keys of texts that are gone or
    /// replaced by it are overwritten. On an error nothing is known.
    /// `now`: somebody wanted something gone, so it is flushed at once.
    /// Otherwise [`Vault::tidy`] does that soon.
    pub(crate) fn commit(&mut self, ops: Vec<Op>, now: bool) -> Result<(), CoreError> {
        // (Also if there is nothing to write: nobody may go on as if what is
        // in memory were on the disk.)
        if let Some(t) = self.trouble() {
            return Err(CoreError::Private(t));
        }
        if ops.is_empty() {
            return Ok(());
        }
        if self.files.is_none() {
            return Err(CoreError::NotAllowed(
                "Private messages don't work yet.".into(),
            ));
        }
        let done = self.try_commit(ops);
        self.failed = done.is_err();
        if done.is_ok() && now {
            self.tidy();
        }
        done
    }

    fn try_commit(&mut self, ops: Vec<Op>) -> Result<(), CoreError> {
        let path = self.path.clone();
        let mut out = Vec::with_capacity(ops.len() + 2);
        if self.get(b"v").is_none() {
            out.push(KvOp::Put(b"v".to_vec(), vec![VERSION].into()));
        }
        let mut old: BTreeSet<u32> = BTreeSet::new();
        let mut new: BTreeMap<Vec<u8>, u32> = BTreeMap::new();
        for op in ops {
            let (Op::Put(name, _) | Op::Delete(name)) = &op;
            if is_text(name) {
                old.extend(self.get(name).and_then(slot_of));
                old.extend(new.remove(name));
            }
            out.push(match op {
                Op::Delete(name) => KvOp::Delete(name),
                Op::Put(name, value) if !is_text(&name) => KvOp::Put(name, value.into()),
                Op::Put(name, value) => {
                    let key: [u8; KEY] = random_bytes().map_err(|_| CoreError::NoRandomness)?;
                    let slot = self.free.pop().unwrap_or_else(|| {
                        self.slots += 1;
                        self.slots - 1
                    });
                    self.write(place(slot), &key).map_err(io(&path, "write"))?;
                    let value = sealed(slot, &key, &name, &value)?;
                    new.insert(name.clone(), slot);
                    KvOp::Put(name, value.into())
                }
            });
        }
        if !new.is_empty() {
            self.flush().map_err(io(&path, "flush"))?;
            self.flushed = self.done;
        }
        #[cfg(test)]
        if self.disk_full {
            return Err(io(&path, "write")(std::io::ErrorKind::StorageFull.into()));
        }
        let number = self.number + 1;
        let g = [number.to_le_bytes(), self.flushed.to_le_bytes()].concat();
        out.push(KvOp::Put(LAST.to_vec(), g.into()));
        if let Some((kv, _)) = &mut self.files {
            kv.commit(out)?;
        }
        self.number = number;
        self.note();
        for slot in old {
            self.wipe(slot);
        }
        Ok(())
    }

    /// Everything beside the keys is on the disk if this is `Ok`. If not,
    /// nobody can tell what is, and the next try may succeed without it. So
    /// what was to be overwritten is overwritten once more.
    fn flush(&mut self) -> std::io::Result<()> {
        let done = match &self.files {
            Some((_, keys)) => keys.sync_data(),
            None => Ok(()),
        };
        #[cfg(test)]
        let done = match std::mem::take(&mut self.sync_fails) {
            true => Err(std::io::ErrorKind::Other.into()),
            false => done,
        };
        let of = match done {
            Ok(()) => &mut self.free,
            Err(_) => &mut self.unwiped,
        };
        of.append(&mut self.wiped);
        (self.dirty, self.unnoted) = (done.is_err(), done.is_err());
        done
    }

    fn wipe(&mut self, slot: u32) {
        match self.write(place(slot), &[0; KEY]) {
            Ok(()) => self.wiped.push(slot),
            Err(_) => self.unwiped.push(slot),
        }
    }

    /// Sees to it that what was overwritten is on the disk. If that fails,
    /// the next time it is done again.
    pub(crate) fn tidy(&mut self) {
        for slot in std::mem::take(&mut self.unwiped) {
            self.wipe(slot);
        }
        if self.unnoted {
            self.note();
        }
        if self.dirty {
            let _ = self.flush();
        }
    }
}

impl Drop for Vault {
    fn drop(&mut self) {
        if !self.failed {
            self.tidy();
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn put(k: &str, v: &str) -> Op {
        Op::Put(k.into(), v.into())
    }

    fn all(v: &Vault) -> Vec<Option<String>> {
        let texts = v.texts(b"l/").unwrap().into_iter();
        let text = |t: Option<Vec<u8>>| t.map(|t| String::from_utf8(t).unwrap());
        texts.map(|(_, t)| text(t)).collect()
    }

    fn some(t: &str) -> Option<String> {
        Some(t.into())
    }

    /// Whoever took the disk before a deletion has only what was there then.
    /// With the file as it is after that, the old records say nothing.
    #[test]
    fn a_deleted_text_cant_be_read_with_the_keys_that_are_left() {
        let d = tempfile::tempdir().unwrap();
        let mut v = Vault::open(d.path()).unwrap();
        v.commit(vec![put("l/a", "one"), put("l/b", "two")], false)
            .unwrap();
        v.commit(vec![put("l/b", "two again"), put("p/x", "open")], false)
            .unwrap();
        let bytes = std::fs::read(d.path().join(FILE)).unwrap();
        for text in ["one", "two"] {
            assert!(!bytes.windows(3).any(|w| w == text.as_bytes()));
        }
        v.commit(vec![Op::Delete(b"l/a".to_vec())], true).unwrap();
        let keys = std::fs::read(d.path().join(KEYS)).unwrap();
        let old = d.path().join("old");
        std::fs::write(&old, &bytes).unwrap();
        let then = salvage(&std::fs::read(&old).unwrap()).0.into_iter();
        let then = then.filter(|(k, _)| is_text(k));
        let then: Vec<_> = then.map(|(k, v)| text_of(&keys, &k, &v)).collect();
        assert_eq!(then, [None, Some(b"two again".to_vec())]);
        v.commit(vec![put("l/c", "three")], false).unwrap();
        drop(v);
        let v = Vault::open(d.path()).unwrap();
        assert_eq!(all(&v), [some("two again"), some("three")]);
        assert_eq!(v.get(b"p/x"), Some(&b"open"[..]));
        assert!(v.slots <= 4, "places are used again: {}", v.slots);
    }

    /// It stops after the deletion is written and before the key is gone.
    #[test]
    fn the_next_start_destroys_what_was_left() {
        let d = tempfile::tempdir().unwrap();
        let mut v = Vault::open(d.path()).unwrap();
        v.commit(vec![put("l/a", "one"), put("l/b", "two")], false)
            .unwrap();
        let keys = std::fs::read(d.path().join(KEYS)).unwrap();
        v.commit(vec![Op::Delete(b"l/a".to_vec())], true).unwrap();
        drop(v);
        std::fs::write(d.path().join(KEYS), &keys).unwrap();
        let v = Vault::open(d.path()).unwrap();
        assert_eq!(all(&v), [some("two")]);
        let left = std::fs::read(d.path().join(KEYS)).unwrap();
        let used = left[HEAD..].chunks(KEY);
        assert_eq!(used.filter(|k| k.iter().any(|b| *b != 0)).count(), 1);
    }

    #[test]
    fn after_a_failed_write_it_is_what_it_was() {
        let d = tempfile::tempdir().unwrap();
        let mut v = Vault::open(d.path()).unwrap();
        v.commit(vec![put("l/a", "one")], false).unwrap();
        v.disk_full = true;
        assert!(v.commit(vec![put("l/a", "two")], false).is_err());
        v.disk_full = false;
        assert!(v.failed());
        assert!(v.commit(vec![put("l/a", "two")], false).is_err(), "no more");
        drop(v);
        let mut v = Vault::open(d.path()).unwrap();
        assert_eq!(all(&v), [some("one")]);
        v.commit(vec![put("l/a", "two")], false).unwrap();
        assert_eq!(all(&v), [some("two")]);
    }

    fn both(d: &Path) -> (Option<Vec<u8>>, Option<Vec<u8>>) {
        let read = |name| std::fs::read(d.join(name)).ok();
        (read(FILE), read(KEYS))
    }

    /// Three messages, and where each record of the file ends.
    fn three(d: &Path) -> Vec<usize> {
        let mut v = Vault::open(d).unwrap();
        let mut ends = Vec::new();
        for t in ["a", "b", "c"] {
            v.commit(vec![put(&format!("l/{t}"), t)], false).unwrap();
            ends.push(std::fs::metadata(d.join(FILE)).unwrap().len() as usize);
        }
        ends
    }

    /// Opening is refused, and neither file is touched.
    fn is_left_alone(d: &Path, why: &str) {
        let was = both(d);
        for _ in 0..2 {
            let no = Vault::open(d).err();
            let damaged = matches!(no, Some(CoreError::Private(PrivateTrouble::Damaged)));
            assert!(damaged, "{why}: {no:?}");
            assert!(both(d) == was, "{why}: a file was changed");
        }
    }

    /// One wrong byte anywhere in what was saved, or a part that is gone.
    #[test]
    fn damage_changes_neither_file() {
        let d = tempfile::tempdir().unwrap();
        let ends = three(d.path());
        let (kv, keys) = both(d.path());
        let (kv, keys) = (kv.unwrap(), keys.unwrap());
        for at in 0..kv.len() {
            let mut bad = kv.clone();
            bad[at] ^= 1;
            std::fs::write(d.path().join(FILE), bad).unwrap();
            is_left_alone(d.path(), &format!("byte {at}"));
        }
        // Whatever was saved, and isn't there any more.
        for end in (0..ends[2]).step_by(7).chain(ends[..2].iter().copied()) {
            std::fs::write(d.path().join(FILE), &kv[..end]).unwrap();
            is_left_alone(d.path(), &format!("only {end} bytes"));
        }
        std::fs::remove_file(d.path().join(FILE)).unwrap();
        is_left_alone(d.path(), "no messages");
        std::fs::write(d.path().join(FILE), &kv).unwrap();
        for end in 0..keys.len() {
            std::fs::write(d.path().join(KEYS), &keys[..end]).unwrap();
            is_left_alone(d.path(), &format!("only {end} bytes of keys"));
        }
        std::fs::remove_file(d.path().join(KEYS)).unwrap();
        is_left_alone(d.path(), "no keys");
        // With the right files back, all is as it was.
        std::fs::write(d.path().join(KEYS), &keys).unwrap();
        let v = Vault::open(d.path()).unwrap();
        assert_eq!(all(&v), [some("a"), some("b"), some("c")]);
    }

    /// One of them is from an earlier day.
    #[test]
    fn files_from_two_days_are_left_alone() {
        let d = tempfile::tempdir().unwrap();
        let mut v = Vault::open(d.path()).unwrap();
        v.commit(vec![put("l/a", "one")], false).unwrap();
        let old = both(d.path());
        v.commit(vec![put("l/b", "two")], false).unwrap();
        v.commit(vec![put("l/c", "three")], false).unwrap();
        drop(v);
        let new = both(d.path());
        std::fs::write(d.path().join(FILE), old.0.unwrap()).unwrap();
        is_left_alone(d.path(), "older messages");
        std::fs::write(d.path().join(FILE), new.0.unwrap()).unwrap();
        std::fs::write(d.path().join(KEYS), old.1.unwrap()).unwrap();
        is_left_alone(d.path(), "older keys");
        std::fs::write(d.path().join(KEYS), new.1.unwrap()).unwrap();
        let mut v = Vault::open(d.path()).unwrap();
        assert_eq!(all(&v).len(), 3);
        // The same if places were used again, and both are as long as before.
        let mut keys = Vec::new();
        for n in 0..8 {
            v.commit(vec![put("l/a", &format!("{n}"))], true).unwrap();
            keys.push(both(d.path()).1.unwrap());
        }
        drop(v);
        assert_eq!(keys[5].len(), keys[7].len());
        std::fs::write(d.path().join(KEYS), &keys[5]).unwrap();
        is_left_alone(d.path(), "older keys as long as these");
    }

    /// The program stopped while it was writing the last record: whatever of
    /// it is there, it never happened, and all before it is there.
    #[test]
    fn a_write_that_was_interrupted_is_cut_off() {
        let d = tempfile::tempdir().unwrap();
        let mut v = Vault::open(d.path()).unwrap();
        v.commit(vec![put("l/a", "one")], false).unwrap();
        let start = both(d.path()).0.unwrap().len();
        v.commit(vec![put("l/b", "two")], false).unwrap();
        drop(v);
        let (kv, keys) = both(d.path());
        let (kv, mut keys) = (kv.unwrap(), keys.unwrap());
        // The key is there by then, but not yet that it is done.
        keys[MAGIC.len()] = 1;
        for end in start..kv.len() {
            // (The place for it can be there before what belongs in it.)
            for zeros in [0, kv.len() - end] {
                let mut part = kv[..end].to_vec();
                part.resize(end + zeros, 0);
                std::fs::write(d.path().join(FILE), &part).unwrap();
                std::fs::write(d.path().join(KEYS), &keys).unwrap();
                let v = Vault::open(d.path()).unwrap();
                // (It ends in zeros itself. Then it is all there.)
                let is = if part == kv { 2 } else { 1 };
                assert_eq!(all(&v), [some("one"), some("two")][..is], "{end}");
            }
        }
    }

    /// What is noted beside the keys can be a second old after a power cut.
    /// Damage in the middle is seen all the same.
    #[test]
    fn damage_is_seen_without_the_last_note() {
        let d = tempfile::tempdir().unwrap();
        let mut v = Vault::open(d.path()).unwrap();
        v.commit(vec![put("l/a", "one"), put("l/b", "two")], false)
            .unwrap();
        let (kv, keys) = both(d.path());
        for name in ["p/a", "p/b"] {
            v.commit(vec![put(name, "open")], false).unwrap();
        }
        drop(v);
        let mut bad = std::fs::read(d.path().join(FILE)).unwrap();
        bad[kv.unwrap().len() + 20] ^= 1;
        std::fs::write(d.path().join(FILE), bad).unwrap();
        std::fs::write(d.path().join(KEYS), keys.unwrap()).unwrap();
        is_left_alone(d.path(), "damage in the middle");
    }

    /// A key goes for good. Before one does, what says that it isn't needed
    /// has to be on the disk, and not only in the system's memory.
    #[test]
    fn no_key_goes_before_the_messages_are_flushed() {
        let d = tempfile::tempdir().unwrap();
        let mut v = Vault::open(d.path()).unwrap();
        v.commit(vec![put("l/a", "one")], false).unwrap();
        let (_, keys) = both(d.path());
        v.commit(vec![Op::Delete(b"l/a".to_vec())], false).unwrap();
        drop(v);
        // It stopped before the key was overwritten.
        std::fs::write(d.path().join(KEYS), keys.unwrap()).unwrap();
        let was = both(d.path());
        broken::FLUSH.set(true);
        assert!(Vault::open(d.path()).is_err());
        broken::FLUSH.set(false);
        assert!(both(d.path()) == was, "a key went before that");
        Vault::open(d.path()).unwrap();
        assert!(both(d.path()) != was);
    }

    /// The system forgets what it couldn't write, and the next flush works
    /// without it. So it is written again.
    #[test]
    fn an_overwritten_key_is_overwritten_again_if_the_flush_fails() {
        let d = tempfile::tempdir().unwrap();
        let mut v = Vault::open(d.path()).unwrap();
        v.commit(vec![put("l/a", "one"), put("l/b", "two")], false)
            .unwrap();
        let (_, keys) = both(d.path());
        v.sync_fails = true;
        v.commit(vec![Op::Delete(b"l/a".to_vec())], true).unwrap();
        // What the disk has after that: the old key.
        let mut now = std::fs::read(d.path().join(KEYS)).unwrap();
        now[HEAD..].copy_from_slice(&keys.unwrap()[HEAD..]);
        std::fs::write(d.path().join(KEYS), &now).unwrap();
        v.tidy();
        let left = std::fs::read(d.path().join(KEYS)).unwrap();
        assert!(left[HEAD..HEAD + KEY].iter().all(|b| *b == 0));
        // Only now its place is used again.
        v.commit(vec![put("l/c", "three")], false).unwrap();
        assert_eq!((v.slots, all(&v)), (2, vec![some("two"), some("three")]));
    }

    fn keep(all: Vec<(Vec<u8>, Vec<u8>)>, _lost: u64) -> Vec<Op> {
        all.into_iter().map(|(k, v)| Op::Put(k, v)).collect()
    }

    /// Both files are put aside, and what can be read goes on.
    #[test]
    fn starting_anew_keeps_what_can_be_read() {
        let d = tempfile::tempdir().unwrap();
        let ends = three(d.path());
        let path = d.path().join(FILE);
        let mut bad = std::fs::read(&path).unwrap();
        bad[ends[0] + 30] ^= 1;
        std::fs::write(&path, bad).unwrap();
        let was = both(d.path());
        for n in 1..3 {
            let at = d.path().to_path_buf();
            // Wherever it stops, nothing is lost.
            for at_step in [1, 2] {
                broken::STEP.set(Some(at_step));
                assert!(Vault::start_anew(&at, keep).is_err());
                broken::STEP.set(None);
                if at_step == 1 {
                    assert!(both(&at) == was, "nothing has happened yet");
                }
            }
            let v = Vault::open(&at).unwrap();
            assert_eq!(all(&v), [some("a"), some("c")]);
            drop(v);
            let aside = at.join(format!("{ASIDE}-{n}"));
            let read = |name| std::fs::read(aside.join(name)).ok();
            assert!((read("private.kv"), read("private.keys")) == was);
            assert!(!at.join(NEW).exists());
            // It happens once more.
            std::fs::write(at.join(FILE), was.0.as_ref().unwrap()).unwrap();
            std::fs::write(at.join(KEYS), was.1.as_ref().unwrap()).unwrap();
        }
    }

    /// The right files were put back after an attempt that was stopped: what
    /// it had put together doesn't stay around.
    #[test]
    fn an_attempt_that_was_stopped_leaves_nothing() {
        let d = tempfile::tempdir().unwrap();
        three(d.path());
        let (good, _) = both(d.path());
        std::fs::write(d.path().join(FILE), b"whatever").unwrap();
        broken::STEP.set(Some(1));
        assert!(Vault::start_anew(d.path(), keep).is_err());
        broken::STEP.set(None);
        assert!(d.path().join(NEW).exists());
        std::fs::write(d.path().join(FILE), good.unwrap()).unwrap();
        assert_eq!(all(&Vault::open(d.path()).unwrap()).len(), 3);
        assert!(!d.path().join(NEW).exists());
    }

    /// The second step of starting anew fails, and somebody presses the
    /// button again.
    #[test]
    fn starting_anew_twice_empties_nothing() {
        let d = tempfile::tempdir().unwrap();
        let ends = three(d.path());
        let path = d.path().join(FILE);
        let mut bad = std::fs::read(&path).unwrap();
        bad[ends[0] + 30] ^= 1;
        std::fs::write(&path, bad).unwrap();
        broken::STEP.set(Some(2));
        assert!(Vault::start_anew(d.path(), keep).is_err());
        assert!(Vault::start_anew(d.path(), keep).is_err() || !d.path().join(NEW).exists());
        broken::STEP.set(None);
        let _ = Vault::start_anew(d.path(), keep);
        let v = Vault::open(d.path()).unwrap();
        assert_eq!(all(&v), [some("a"), some("c")]);
        drop(v);
        // And with neither file there is nothing to start from.
        std::fs::remove_file(d.path().join(FILE)).unwrap();
        std::fs::remove_file(d.path().join(KEYS)).unwrap();
        assert!(Vault::start_anew(d.path(), keep).is_err());
    }

    /// The file was just written anew, in several pieces, and nothing was
    /// added since. Damage anywhere in it is damage.
    #[test]
    fn damage_right_after_it_was_written_anew_is_seen() {
        let d = tempfile::tempdir().unwrap();
        let mut v = Vault::open(d.path()).unwrap();
        for t in ["a", "b", "c"] {
            let text = "x".repeat(3 << 20);
            v.commit(vec![put(&format!("l/{t}"), &text)], false)
                .unwrap();
        }
        v.files.as_mut().unwrap().0.compact().unwrap();
        drop(v);
        let good = both(d.path()).0.unwrap();
        // Where the first piece ends.
        let first = 8 + 12 + u32::from_le_bytes(*good[8..].first_chunk().unwrap()) as usize;
        assert!(first < good.len());
        let mut late = good.clone();
        let end = late.len();
        late[end - 10] ^= 1;
        let mut long = good.clone();
        long[first + 2] ^= 0x10;
        let all = [
            ("the last piece", late),
            ("a length", long),
            ("half of it", good[..good.len() / 2].to_vec()),
            ("only the first piece", good[..first].to_vec()),
        ];
        for (what, bytes) in all {
            std::fs::write(d.path().join(FILE), bytes).unwrap();
            is_left_alone(d.path(), what);
        }
        std::fs::write(d.path().join(FILE), good).unwrap();
        assert!(Vault::open(d.path()).is_ok());
    }

    /// A part of a file can't be read, as on a disk with a bad sector. All
    /// outside of it goes on.
    #[test]
    fn a_block_that_cant_be_read_costs_only_itself() {
        for name in [FILE, KEYS] {
            let d = tempfile::tempdir().unwrap();
            let mut v = Vault::open(d.path()).unwrap();
            let text = |n| format!("{n} {}", "x".repeat(60));
            for n in 0..300 {
                v.commit(vec![put(&format!("l/{n:03}"), &text(n))], false)
                    .unwrap();
            }
            drop(v);
            broken::UNREADABLE.set(Some((name, 4096..8192)));
            let why = Vault::open(d.path()).err();
            assert!(why.is_some_and(|e| cant_read(&e)), "{name}");
            let mut lost = 0;
            let v = Vault::start_anew(d.path(), |all, n| {
                lost = n;
                keep(all, n)
            });
            broken::UNREADABLE.set(None);
            let there = all(&v.unwrap());
            assert!(there.len() > 150, "{name}: {}", there.len());
            assert_eq!(there.len() as u64 + lost, 300, "{name}");
            for t in there {
                let t = t.unwrap();
                let n: u32 = t.split(' ').next().unwrap().parse().unwrap();
                assert_eq!(t, text(n));
            }
        }
    }

    /// One wrong byte costs the messages near it, also in a file that was
    /// written anew.
    #[test]
    fn one_wrong_byte_costs_little() {
        let d = tempfile::tempdir().unwrap();
        let mut v = Vault::open(d.path()).unwrap();
        let text = "x".repeat(1900);
        let many = |n| put(&format!("l/{n:04}"), &text);
        v.commit((0..1000).map(many).collect(), false).unwrap();
        v.files.as_mut().unwrap().0.compact().unwrap();
        drop(v);
        for round in 0..2 {
            let path = d.path().join(FILE);
            let mut bad = std::fs::read(&path).unwrap();
            let at = bad.len() / 2;
            bad[at] ^= 1;
            std::fs::write(&path, bad).unwrap();
            let v = Vault::start_anew(d.path(), keep).unwrap();
            // The second time the file is one that starting anew has made.
            let there = all(&v).len();
            assert!(there > 900, "{round}: {there}");
        }
    }

    /// The keys are from before a text was deleted. They don't stay beside
    /// it.
    #[test]
    fn what_was_deleted_cant_be_read_in_what_is_put_aside() {
        let d = tempfile::tempdir().unwrap();
        let mut v = Vault::open(d.path()).unwrap();
        v.commit(vec![put("l/a", "a secret"), put("l/b", "two")], false)
            .unwrap();
        let keys = both(d.path()).1.unwrap();
        v.commit(vec![Op::Delete(b"l/a".to_vec())], true).unwrap();
        v.commit(vec![put("l/c", "three")], false).unwrap();
        v.commit(vec![put("l/b", "two again")], true).unwrap();
        drop(v);
        let records = both(d.path()).0.unwrap();
        std::fs::write(d.path().join(KEYS), keys).unwrap();
        is_left_alone(d.path(), "older keys");
        drop(Vault::start_anew(d.path(), keep).unwrap());
        let aside = d.path().join(format!("{ASIDE}-1"));
        let keys = std::fs::read(aside.join("private.keys")).unwrap();
        assert!(std::fs::read(aside.join("private.kv")).unwrap() == records);
        // Whatever name and place: nothing opens the two that are gone.
        for name in [&b"l/a"[..], b"l/b"] {
            for at in 0..records.len() {
                let Some(len) = records[at..].first_chunk() else {
                    break;
                };
                let len = u32::from_le_bytes(*len) as usize;
                let value = records[at + 4..].get(..len).filter(|_| len < 200);
                let text = value.and_then(|v| text_of(&keys, name, v));
                assert_eq!(text, None);
            }
        }
    }

    /// A name or an ID that somebody else chose looks like a record that
    /// deletes everything. Nobody falls for it.
    #[test]
    fn a_record_in_a_record_deletes_nothing() {
        let d = tempfile::tempdir().unwrap();
        let mut v = Vault::open(d.path()).unwrap();
        v.commit(vec![put("l/a", "one"), put("l/b", "two")], false)
            .unwrap();
        let start = both(d.path()).0.unwrap().len();
        // As `KvOp::DeletePrefix(b"l/")`, with the right checksum.
        let other = d.path().join("other");
        let (mut kv, _) = KvStore::open(&other).unwrap();
        kv.commit(vec![KvOp::DeletePrefix(b"l/".to_vec())]).unwrap();
        drop(kv);
        let planted = std::fs::read(&other).unwrap()[8..].to_vec();
        assert!(planted.len() <= 32);
        v.commit(vec![Op::Put(b"f/x".to_vec(), planted)], false)
            .unwrap();
        v.commit(vec![put("l/c", "three")], false).unwrap();
        drop(v);
        let path = d.path().join(FILE);
        let good = std::fs::read(&path).unwrap();
        // One wrong byte in the record around it: in its text, or in how
        // long it is.
        for at in [start + 12, start] {
            let mut bad = good.clone();
            bad[at] ^= 1;
            let other = d.path().join("bad");
            std::fs::write(&other, bad).unwrap();
            let all = salvage(&std::fs::read(&other).unwrap()).0;
            for name in [&b"l/a"[..], b"l/b", b"l/c"] {
                assert!(all.contains_key(name), "{at}");
            }
        }
    }

    /// The same with one that deletes a single message, whose ID everybody in
    /// the conversation knows. Where only the text around it is damaged, its
    /// end is known, and nobody looks inside.
    #[test]
    fn a_record_in_a_damaged_text_is_none() {
        let d = tempfile::tempdir().unwrap();
        let mut v = Vault::open(d.path()).unwrap();
        v.commit(vec![put("l/a", "one")], false).unwrap();
        let start = both(d.path()).0.unwrap().len();
        let other = d.path().join("other");
        let (mut kv, _) = KvStore::open(&other).unwrap();
        kv.commit(vec![KvOp::Delete(b"l/a".to_vec())]).unwrap();
        drop(kv);
        let planted = std::fs::read(&other).unwrap()[8..].to_vec();
        v.commit(vec![Op::Put(b"f/x".to_vec(), planted)], false)
            .unwrap();
        v.commit(vec![put("l/b", "two")], false).unwrap();
        drop(v);
        let mut bad = both(d.path()).0.unwrap();
        bad[start + 12] ^= 1;
        let all = salvage(&bad).0;
        assert!(all.contains_key(&b"l/a"[..]) && all.contains_key(&b"l/b"[..]));
    }

    /// The number beside the keys is a second old after a power cut. The
    /// next start puts that right, and doesn't wait for the next message.
    #[test]
    fn the_next_start_notes_what_it_found() {
        let d = tempfile::tempdir().unwrap();
        let mut v = Vault::open(d.path()).unwrap();
        v.commit(vec![put("l/a", "one")], false).unwrap();
        let keys = both(d.path()).1.unwrap();
        v.commit(vec![put("p/a", "open")], false).unwrap();
        drop(v);
        let right = both(d.path()).1.unwrap();
        assert!(keys != right);
        std::fs::write(d.path().join(KEYS), keys).unwrap();
        drop(Vault::open(d.path()).unwrap());
        assert!(both(d.path()).1.unwrap() == right);
    }

    /// The disk is full while it starts anew. Nothing of the attempt stays,
    /// and nobody takes half of it for all.
    #[test]
    fn half_an_attempt_is_never_used() {
        for stops in [false, true] {
            let d = tempfile::tempdir().unwrap();
            three(d.path());
            std::fs::write(d.path().join(FILE), b"whatever").unwrap();
            broken::STEP.set(Some(0));
            assert!(Vault::start_anew(d.path(), |_, _| vec![put("l/a", "a")]).is_err());
            broken::STEP.set(None);
            let names = std::fs::read_dir(d.path()).unwrap();
            let names = names.map(|f| f.unwrap().file_name());
            assert_eq!(names.collect::<Vec<_>>(), [DIR]);
            if stops {
                // As if it had stopped just there.
                let half = d.path().join(HALF);
                std::fs::create_dir(&half).unwrap();
                std::fs::write(half.join("private.keys"), b"POOCHKY1").unwrap();
                std::fs::rename(d.path().join(DIR), d.path().join("mine")).unwrap();
                let v = Vault::open(d.path()).unwrap();
                assert_eq!(all(&v), []);
                assert!(!half.exists());
            }
        }
    }

    /// Everything that can happen to the two files, in any order, against a
    /// list of what was said.
    #[test]
    fn whatever_happens_to_the_files_no_text_goes_without_a_word() {
        use pooch_transport_mem::SimRng;
        let cases = std::env::var("PROPTEST_CASES").ok();
        let cases = cases.and_then(|v| v.parse().ok()).unwrap_or(256);
        let (mut refused, mut cut, mut both_old) = (0, 0, 0);
        let (mut anew, mut unread, mut again) = (0, 0, 0);
        for seed in 0..cases {
            let mut rng = SimRng::new(seed);
            let d = tempfile::tempdir().unwrap();
            let file = |name| d.path().join(name);
            let mut v = Vault::open(d.path()).unwrap();
            // What is there, and every text that is gone for good.
            let mut there: BTreeMap<String, String> = BTreeMap::new();
            let mut gone: BTreeSet<String> = BTreeSet::new();
            let mut days = Vec::new();
            let mut n = 0;
            for _ in 0..rng.range(3, 14) {
                let (mut ops, mut next) = (Vec::new(), there.clone());
                for _ in 0..rng.range(1, 4) {
                    let name = format!("l/{}", rng.below(6));
                    if rng.below(3) == 0 {
                        next.remove(&name);
                        ops.push(Op::Delete(name.into_bytes()));
                    } else {
                        n += 1;
                        ops.push(put(&name, &format!("text {n}")));
                        next.insert(name, format!("text {n}"));
                    }
                }
                let fails = rng.below(8) == 0;
                v.disk_full = fails;
                let done = v.commit(ops, rng.below(3) == 0);
                assert_eq!(done.is_err(), fails);
                if fails {
                    v = Vault::open(d.path()).unwrap();
                } else {
                    let was = std::mem::replace(&mut there, next);
                    let now: BTreeSet<&String> = there.values().collect();
                    gone.extend(was.into_values().filter(|t| !now.contains(t)));
                }
                if rng.below(4) == 0 {
                    drop(v);
                    v = Vault::open(d.path()).unwrap();
                }
                v.tidy();
                let day = both(d.path());
                days.push((day.0.unwrap(), day.1.unwrap(), there.clone()));
            }
            if rng.below(3) == 0 {
                // It was just written anew, in several pieces.
                let kv = &mut v.files.as_mut().unwrap().0;
                kv.in_pieces_of(rng.range(60, 300) as usize);
                kv.compact().unwrap();
                anew += 1;
            }
            drop(v);
            let name = [FILE, KEYS][rng.index(2)];
            let mut bytes = std::fs::read(file(name)).unwrap();
            let old = rng.index(days.len());
            let last = old + 1 == days.len();
            let what = rng.below(6);
            match what {
                0 => {
                    let at = rng.index(bytes.len());
                    bytes[at] ^= 1 << rng.below(8);
                    std::fs::write(file(name), bytes).unwrap();
                }
                1 => {
                    let end = rng.index(bytes.len());
                    std::fs::write(file(name), &bytes[..end]).unwrap();
                }
                2 => std::fs::remove_file(file(name)).unwrap(),
                3 => {
                    let (kv, keys, _) = &days[old];
                    let of = if name == FILE { kv } else { keys };
                    std::fs::write(file(name), of).unwrap();
                }
                // A part of it can't be read.
                4 => {
                    let at = rng.index(bytes.len());
                    let end = bytes.len().min(at + rng.range(1, 200) as usize);
                    broken::UNREADABLE.set(Some((name, at as u64..end as u64)));
                    unread += 1;
                }
                // Both are from the same moment: nobody can tell.
                _ => {
                    std::fs::write(file(FILE), &days[old].0).unwrap();
                    std::fs::write(file(KEYS), &days[old].1).unwrap();
                    let v = Vault::open(d.path()).unwrap();
                    let was = days[old].2.values().cloned().map(Some);
                    assert_eq!(all(&v), was.collect::<Vec<_>>(), "seed {seed}");
                    both_old += u32::from(!last);
                    continue;
                }
            }
            let was = both(d.path());
            let texts = match Vault::open(d.path()) {
                Ok(v) => {
                    cut += 1;
                    all(&v)
                }
                Err(e) => {
                    let damaged = matches!(e, CoreError::Private(PrivateTrouble::Damaged));
                    assert!(damaged || (what == 4 && cant_read(&e)), "seed {seed}: {e}");
                    assert!(both(d.path()) == was, "seed {seed}: changed");
                    refused += 1;
                    let mut lost = 0;
                    let mut choose = |all, n| {
                        lost = n;
                        keep(all, n)
                    };
                    if rng.below(3) == 0 {
                        // It fails somewhere, and somebody tries again.
                        broken::STEP.set(Some(rng.below(3) as u8));
                        assert!(Vault::start_anew(d.path(), &mut choose).is_err());
                        broken::STEP.set(None);
                        again += 1;
                    }
                    let v = Vault::start_anew(d.path(), &mut choose);
                    broken::UNREADABLE.take();
                    let texts = all(&v.unwrap());
                    assert!(texts.iter().all(Option::is_some), "seed {seed}");
                    for t in texts.iter().flatten() {
                        assert!(!gone.contains(t), "seed {seed}: {t} is back");
                    }
                    let now: BTreeSet<&String> = texts.iter().flatten().collect();
                    let away = there.values().filter(|t| !now.contains(t)).count();
                    let why = format!("seed {seed}: {away} away, {lost} said, {what} {name}");
                    assert!(lost > 0 || away == 0, "{why}");
                    continue;
                }
            };
            // It opened: then all is there, or it says which aren't.
            assert_eq!(texts.len(), there.len(), "seed {seed}: {what} {name}");
            for (t, is) in texts.iter().zip(there.values()) {
                assert!(t.as_ref().is_none_or(|t| t == is), "seed {seed}");
            }
        }
        println!("{refused} refused, {cut} opened, {both_old} both old");
        println!("{anew} written anew, {unread} not readable, {again} tried again");
        assert!(refused > 20 && cut > 0 && both_old > 0);
    }

    #[cfg(unix)]
    #[test]
    fn the_keys_are_owner_only() {
        let d = tempfile::tempdir().unwrap();
        drop(Vault::open(d.path()).unwrap());
        let keys = check_private(&d.path().join(KEYS)).unwrap();
        assert_eq!(keys, PrivacyCheck::Private);
        // Also if something loosened it.
        use std::os::unix::fs::PermissionsExt;
        let open = std::fs::Permissions::from_mode(0o644);
        std::fs::set_permissions(d.path().join(KEYS), open).unwrap();
        drop(Vault::open(d.path()).unwrap());
        let keys = check_private(&d.path().join(KEYS)).unwrap();
        assert_eq!(keys, PrivacyCheck::Private);
    }
}
