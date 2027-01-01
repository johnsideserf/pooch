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
//! private.keys = "POOCHKY1"  key:32*              a slot for each text
//! value        = slot:u32le  XChaCha20-Poly1305(key, 0, name of the record, …)
//! ```
//!
//! - A key is used once, so the nonce can be zero. A text that changes gets
//!   a new key, and the old one goes.
//! - **Writing:** the keys are on the disk before the texts are.
//! - **Deleting:** the key is overwritten as soon as the deletion is on the
//!   disk. If the computer stops in between, the next start does it: a key
//!   that belongs to no record is overwritten.
//! - After a write that failed nothing more is written. Whoever uses this
//!   opens it anew, and so knows what is really there ([`Vault::failed`]).
//!
//! As with every file, what the disk itself keeps of overwritten places,
//! and copies of the folder, are out of reach. Nobody is protected by this
//! from somebody who has both files: they are as readable as before.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use pooch_crypto::{aead, random_bytes};
use pooch_store::files::{Privacy, write_atomic};
use pooch_store::{KvOp, KvStore, StoreError};

use crate::error::CoreError;

/// The keys, in a member profile.
pub const KEYS: &str = "private.keys";
/// The records.
pub const FILE: &str = "private.kv";

const MAGIC: &[u8; 8] = b"POOCHKY1";
const KEY: usize = 32;
/// Changes if an app from before would take the records for damaged.
const VERSION: u8 = 1;
/// Records with a text in them, by how their names begin.
const TEXTS: [&[u8]; 5] = [b"l/", b"o/", b"w/", b"x/", b"q/"];

fn is_text(name: &[u8]) -> bool {
    TEXTS.iter().any(|t| name.starts_with(t))
}

fn slot_of(value: &[u8]) -> Option<u32> {
    value.first_chunk().map(|b| u32::from_le_bytes(*b))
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

fn place(slot: u32) -> SeekFrom {
    SeekFrom::Start((MAGIC.len() + slot as usize * KEY) as u64)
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
type Text = (Vec<u8>, Option<Vec<u8>>);

/// The two files.
pub(crate) struct Vault {
    /// `None` as long as private messages are off ([`super::switch`]): then
    /// there is no file either.
    files: Option<(KvStore, File)>,
    path: PathBuf,
    slots: u32,
    free: Vec<u32>,
    /// To be overwritten as soon as the disk lets us.
    unwiped: Vec<u32>,
    /// Something was overwritten that may not be on the disk yet.
    dirty: bool,
    failed: bool,
    /// Writes fail (tests).
    #[cfg(test)]
    pub(crate) disk_full: bool,
}

impl Vault {
    /// Opens (or creates) both in a profile folder.
    pub(crate) fn open(dir: &Path) -> Result<Vault, CoreError> {
        let path = dir.join(KEYS);
        if !super::switch::is_on() {
            return Ok(Vault {
                files: None,
                path,
                slots: 0,
                free: Vec::new(),
                unwiped: Vec::new(),
                dirty: false,
                failed: false,
                #[cfg(test)]
                disk_full: false,
            });
        }
        let (kv, _repair) = KvStore::open(&dir.join(FILE))?;
        if kv.get(b"v").is_some_and(|v| *v != [VERSION]) {
            return Err(CoreError::Cannot(
                "A newer version of Pooch has written the private messages on this device.".into(),
                "Update Pooch.",
            ));
        }
        if !path.exists() {
            write_atomic(&path, MAGIC, Privacy::OwnerOnly)?;
        }
        let io = |doing, source| StoreError::Io {
            path: path.clone(),
            doing,
            source,
        };
        let mut keys = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)
            .map_err(|e| io("open", e))?;
        let mut all = Vec::new();
        keys.read_to_end(&mut all).map_err(|e| io("read", e))?;
        if !all.starts_with(MAGIC) {
            return Err(CoreError::corrupt(&path, "not the keys of messages"));
        }
        let texts = kv.map().iter().filter(|(k, _)| is_text(k));
        let live: BTreeSet<u32> = texts.filter_map(|(_, v)| slot_of(v)).collect();
        let (mut free, mut unwiped) = (Vec::new(), Vec::new());
        // (Half a key at the end, from a write that was cut off, is a slot.)
        let there = all[MAGIC.len()..].chunks(KEY);
        let slots = u32::try_from(there.len()).unwrap_or(u32::MAX);
        for (n, key) in (0..slots).zip(there) {
            if live.contains(&n) {
                continue;
            }
            let of = if key.iter().all(|b| *b == 0) {
                &mut free
            } else {
                &mut unwiped
            };
            of.push(n);
        }
        let mut v = Vault {
            files: Some((kv, keys)),
            path,
            slots,
            free,
            unwiped,
            dirty: false,
            failed: false,
            #[cfg(test)]
            disk_full: false,
        };
        v.tidy();
        Ok(v)
    }

    /// Whether a write failed. What is in memory may not be on the disk, and
    /// nothing more is written.
    pub(crate) fn failed(&self) -> bool {
        self.failed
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
        let mut file = keys;
        let mut all = Vec::new();
        let read = file.seek(SeekFrom::Start(0));
        read.and_then(|_| file.read_to_end(&mut all))
            .map_err(|source| StoreError::Io {
                path: self.path.clone(),
                doing: "read",
                source,
            })?;
        let key = |slot: u32| {
            let at = MAGIC.len() + slot as usize * KEY;
            all.get(at..)?.first_chunk::<KEY>()
        };
        let open = |name: &[u8], value: &[u8]| {
            let key = key(slot_of(value)?)?;
            aead::open_x(key, &[0; 24], name, value.get(4..)?).ok()
        };
        let records = kv.scan(prefix);
        Ok(records.map(|(k, v)| (k.to_vec(), open(k, v))).collect())
    }

    fn write(&mut self, slot: u32, key: &[u8; KEY]) -> std::io::Result<()> {
        #[cfg(test)]
        if self.disk_full {
            return Err(std::io::ErrorKind::StorageFull.into());
        }
        self.dirty = true;
        if let Some((_, keys)) = &mut self.files {
            keys.seek(place(slot))?;
            keys.write_all(key)?;
        }
        Ok(())
    }

    /// Applies `ops` as one transaction. The keys of texts that are gone or
    /// replaced by it are overwritten. On an error nothing is known.
    /// `now`: somebody wanted something gone, so it is flushed at once.
    /// Otherwise [`Vault::tidy`] does that soon.
    pub(crate) fn commit(&mut self, ops: Vec<Op>, now: bool) -> Result<(), CoreError> {
        if ops.is_empty() {
            return Ok(());
        }
        if self.files.is_none() {
            return Err(CoreError::NotAllowed(
                "Private messages don't work yet.".into(),
            ));
        }
        if self.failed {
            return Err(self.trouble(std::io::ErrorKind::Other.into()));
        }
        let done = self.try_commit(ops);
        self.failed = done.is_err();
        if done.is_ok() && now {
            self.tidy();
        }
        done
    }

    fn trouble(&self, source: std::io::Error) -> CoreError {
        let (path, doing) = (self.path.clone(), "write");
        CoreError::Store(StoreError::Io {
            path,
            doing,
            source,
        })
    }

    fn try_commit(&mut self, ops: Vec<Op>) -> Result<(), CoreError> {
        let mut out = Vec::with_capacity(ops.len() + 1);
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
                    self.write(slot, &key).map_err(|e| self.trouble(e))?;
                    let value = sealed(slot, &key, &name, &value)?;
                    new.insert(name.clone(), slot);
                    KvOp::Put(name, value.into())
                }
            });
        }
        if !new.is_empty() {
            self.flush().map_err(|e| self.trouble(e))?;
        }
        #[cfg(test)]
        if self.disk_full {
            return Err(self.trouble(std::io::ErrorKind::StorageFull.into()));
        }
        if let Some((kv, _)) = &mut self.files {
            kv.commit(out)?;
        }
        for slot in old {
            self.wipe(slot);
        }
        Ok(())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        if let Some((_, keys)) = &self.files {
            keys.sync_data()?;
        }
        self.dirty = false;
        Ok(())
    }

    fn wipe(&mut self, slot: u32) {
        match self.write(slot, &[0; KEY]) {
            Ok(()) => self.free.push(slot),
            Err(_) => self.unwiped.push(slot),
        }
    }

    /// Sees to it that what was overwritten is on the disk.
    pub(crate) fn tidy(&mut self) {
        for slot in std::mem::take(&mut self.unwiped) {
            self.wipe(slot);
        }
        if self.dirty {
            self.dirty = self.flush().is_err();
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
        let (d, old) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let mut v = Vault::open(d.path()).unwrap();
        v.commit(vec![put("l/a", "one"), put("l/b", "two")], false)
            .unwrap();
        v.commit(vec![put("l/b", "two again"), put("p/x", "open")], false)
            .unwrap();
        let bytes = std::fs::read(d.path().join(FILE)).unwrap();
        for text in ["one", "two"] {
            assert!(!bytes.windows(3).any(|w| w == text.as_bytes()));
        }
        std::fs::write(old.path().join(FILE), &bytes).unwrap();
        v.commit(vec![Op::Delete(b"l/a".to_vec())], true).unwrap();
        let keys = std::fs::read(d.path().join(KEYS)).unwrap();
        std::fs::write(old.path().join(KEYS), keys).unwrap();
        assert_eq!(
            all(&Vault::open(old.path()).unwrap()),
            [None, some("two again")]
        );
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
        let used = left[MAGIC.len()..].chunks(KEY);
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

    #[cfg(unix)]
    #[test]
    fn the_keys_are_owner_only() {
        use pooch_store::files::{PrivacyCheck, check_private};
        let d = tempfile::tempdir().unwrap();
        drop(Vault::open(d.path()).unwrap());
        let keys = check_private(&d.path().join(KEYS)).unwrap();
        assert_eq!(keys, PrivacyCheck::Private);
    }
}
