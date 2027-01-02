//! A small durable key-value store for device state (spike 5): MLS group
//! state and the outbox.
//!
//! ## File format
//!
//! ```text
//! header  = "POOCHKV1"                        (8 bytes)
//! record  = len:u32le  check:[u8; 8]  txn     (the entry log's framing)
//! txn     = 0x01 op*
//! op      = 0x00 klen:u32le key vlen:u32le value      put
//!         / 0x01 klen:u32le key                       delete
//!         / 0x02 klen:u32le prefix                    delete every key with this prefix
//! ```
//!
//! **One record is one transaction.** [`KvStore::commit`] appends the
//! whole transaction in one write and `fsync`s it before returning; on
//! open, records are replayed in order. A crash mid-write leaves a torn
//! last record, which fails its length or checksum, so opening cuts it
//! off: that transaction never happened, and every earlier one is whole.
//! A caller that does something visible (sends an entry) only after
//! `commit` returns can never be ahead of what is on disk.
//!
//! **Compaction.** Overwritten values stay in the file until it grows to
//! several times the live data; then the live map is written to a new
//! file by replacing it (temporary file, `fsync`,
//! rename, directory `fsync`), so a crash leaves either the old file or
//! the new one. That can take several records, which are only together what
//! was live. So the first one says how long the file was then (a `put` with
//! an empty key, which nobody else uses or sees): a file that stops being
//! good before that wasn't interrupted, it is damaged.
//!
//! **Privacy.** The file holds secrets (MLS private keys, epoch secrets),
//! so it is created owner-only (`0600` on Unix) and made so again on open
//! if something loosened it. Windows relies on the per-user data folder's
//! ACLs, as for key files.
//!
//! The whole map is kept in memory, each value once: who reads or writes
//! one shares it ([`Value`]). Besides that, reading and writing take no more
//! than one record of the file at a time.

use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::ops::Bound;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::StoreError;
use crate::files::{Privacy, PrivacyCheck, check_private, make_private, replace, sync_dir};
use crate::log::{RECORD_HEADER, Repair, check};

const MAGIC: &[u8; 8] = b"POOCHKV1";
const TXN_VERSION: u8 = 1;
/// The largest transaction accepted (a big group's ratchet tree fits many
/// times over; anything larger is corruption).
pub const MAX_TXN: usize = 64 << 20;
/// A larger transaction isn't appended: the file is written anew then, in
/// pieces. To append it, all of it has to be in memory a second time, in
/// one piece.
const MOST_AT_ONCE: usize = 16 << 20;
/// Compaction packs this much into one record.
const CHUNK: usize = 4 << 20;
/// No compaction below this file size.
const COMPACT_MIN: u64 = 1 << 20;

/// A value. Whoever hands one over can go on using it: it is shared, and in
/// memory only once.
pub type Value = Arc<[u8]>;

/// One change in a transaction.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KvOp {
    /// Sets `key` to `value`.
    Put(Vec<u8>, Value),
    /// Removes `key` (a no-op if absent).
    Delete(Vec<u8>),
    /// Removes every key starting with the prefix.
    DeletePrefix(Vec<u8>),
}

/// A durable, transactional key-value map in one owner-only file.
#[derive(Debug)]
pub struct KvStore {
    path: PathBuf,
    file: File,
    map: BTreeMap<Vec<u8>, Value>,
    file_len: u64,
    live: u64,
    /// The file was replaced and the new one couldn't be opened: nothing may
    /// be appended to `file`.
    replaced: bool,
    /// The longest record put together so far, to write or to read it.
    most: usize,
    /// How much goes into one record when the file is written anew.
    piece: usize,
    /// The next compaction fails once it has replaced the file.
    #[cfg(test)]
    fail_once: bool,
}

fn put_bytes(out: &mut Vec<u8>, b: &[u8]) -> Result<(), &'static str> {
    let len = u32::try_from(b.len()).map_err(|_| "value too large")?;
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(b);
    Ok(())
}

/// How long `op` is in a transaction.
fn op_len(op: &KvOp) -> usize {
    match op {
        KvOp::Put(k, v) => k.len() + v.len() + 9,
        KvOp::Delete(k) | KvOp::DeletePrefix(k) => k.len() + 5,
    }
}

/// `ops` as one record of the file, in one piece of just the right size.
fn encode_record(ops: &[KvOp]) -> Result<Vec<u8>, &'static str> {
    let len = 1 + ops.iter().map(op_len).sum::<usize>();
    if len > MAX_TXN {
        return Err("record too large");
    }
    let len32 = u32::try_from(len).map_err(|_| "record too large")?;
    let mut out = Vec::with_capacity(RECORD_HEADER + len);
    out.extend_from_slice(&len32.to_le_bytes());
    out.resize(RECORD_HEADER, 0);
    out.push(TXN_VERSION);
    for op in ops {
        match op {
            KvOp::Put(k, v) => {
                out.push(0);
                put_bytes(&mut out, k)?;
                put_bytes(&mut out, v)?;
            }
            KvOp::Delete(k) => {
                out.push(1);
                put_bytes(&mut out, k)?;
            }
            KvOp::DeletePrefix(p) => {
                out.push(2);
                put_bytes(&mut out, p)?;
            }
        }
    }
    let sum = check(len32, &out[RECORD_HEADER..]);
    out[4..RECORD_HEADER].copy_from_slice(&sum);
    Ok(out)
}

fn take<'a>(data: &mut &'a [u8], n: usize) -> Option<&'a [u8]> {
    if data.len() < n {
        return None;
    }
    let (a, b) = data.split_at(n);
    *data = b;
    Some(a)
}

fn take_bytes<'a>(data: &mut &'a [u8]) -> Option<&'a [u8]> {
    let mut len = [0u8; 4];
    len.copy_from_slice(take(data, 4)?);
    take(data, usize::try_from(u32::from_le_bytes(len)).ok()?)
}

fn decode_txn(mut data: &[u8]) -> Option<Vec<KvOp>> {
    let d = &mut data;
    if take(d, 1)? != [TXN_VERSION] {
        return None;
    }
    let mut ops = Vec::new();
    while !d.is_empty() {
        let tag = take(d, 1)?[0];
        let k = take_bytes(d)?.to_vec();
        ops.push(match tag {
            0 => KvOp::Put(k, take_bytes(d)?.into()),
            1 => KvOp::Delete(k),
            2 => KvOp::DeletePrefix(k),
            _ => return None,
        });
    }
    Some(ops)
}

/// What is behind the last good record of a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    /// Nothing.
    Whole,
    /// A part of one more, or zeros where it belongs: so a write looks that
    /// was interrupted. (Damage in the last record can look the same.)
    Interrupted,
    /// Something else. No interrupted write leaves that behind.
    Damaged,
    /// The same, in what was written when the file was written anew: what is
    /// in front of it is only a part, and never was all there was.
    InPart,
}

/// Why there is no good record, and whether that can be a write that was
/// interrupted, as far as the record itself goes.
type Bad = (&'static str, bool);

/// The next record of a file of which `rest` bytes are left: its
/// transaction. `Ok(Err(..))` says why there is no good one. What is read
/// next is behind it.
fn next_record(
    file: &mut impl Read,
    rest: u64,
) -> std::io::Result<Result<(Vec<KvOp>, usize), Bad>> {
    if rest < RECORD_HEADER as u64 {
        std::io::copy(file, &mut std::io::sink())?;
        return Ok(Err(("incomplete record header", true)));
    }
    let mut head = [0u8; RECORD_HEADER];
    file.read_exact(&mut head)?;
    let mut len = [0u8; 4];
    len.copy_from_slice(&head[..4]);
    let len32 = u32::from_le_bytes(len);
    let len = usize::try_from(len32).unwrap_or(usize::MAX);
    if len > MAX_TXN {
        return Ok(Err(("impossible record length", false)));
    }
    if rest - (RECORD_HEADER as u64) < len as u64 {
        std::io::copy(file, &mut std::io::sink())?;
        return Ok(Err(("incomplete record", true)));
    }
    let mut body = vec![0; len];
    file.read_exact(&mut body)?;
    if head[4..] != check(len32, &body) {
        return Ok(Err(("checksum mismatch", true)));
    }
    let ops = decode_txn(&body).ok_or(("unreadable transaction", false));
    Ok(ops.map(|ops| (ops, len)))
}

/// Whether there is nothing but zeros left in `file`.
fn only_zeros(file: &mut impl BufRead) -> std::io::Result<bool> {
    loop {
        let b = file.fill_buf()?;
        if b.is_empty() {
            return Ok(true);
        }
        if b.iter().any(|b| *b != 0) {
            return Ok(false);
        }
        let n = b.len();
        file.consume(n);
    }
}

/// The record at the start of `data`, if there is a good one: its
/// transaction and how long it is. To ask at every place of a large file,
/// it looks at the lengths first, and only then at the checksum.
fn record_at(data: &[u8]) -> Option<(Vec<KvOp>, usize)> {
    let (head, rest) = data.split_at_checked(RECORD_HEADER)?;
    let len32 = u32::from_le_bytes(*head.first_chunk()?);
    let body = rest.get(..usize::try_from(len32).ok()?)?;
    let mut d = body;
    if take(&mut d, 1)? != [TXN_VERSION] {
        return None;
    }
    while !d.is_empty() {
        let tag = take(&mut d, 1)?[0];
        take_bytes(&mut d)?;
        match tag {
            0 => drop(take_bytes(&mut d)?),
            1 | 2 => {}
            _ => return None,
        }
    }
    if head[4..] != check(len32, body) {
        return None;
    }
    Some((decode_txn(body)?, RECORD_HEADER + body.len()))
}

/// How long the damaged record at the start of `data` is, if it is one.
fn bad_record(data: &[u8]) -> Option<usize> {
    let len = usize::try_from(u32::from_le_bytes(*data.first_chunk()?)).ok()?;
    let len = RECORD_HEADER.checked_add(len)?;
    (len > RECORD_HEADER && record_at(data.get(len..)?).is_some()).then_some(len)
}

/// Whether a good record comes behind the first bad one. Then no write was
/// interrupted there: if its length is what is damaged, it can look as if it
/// went on beyond the end of the file.
pub fn goes_on(data: &[u8]) -> bool {
    let mut at = MAGIC.len();
    while let Some((_, len)) = data.get(at..).and_then(record_at) {
        at += len;
    }
    (at + 1..data.len()).any(|at| record_at(&data[at..]).is_some())
}

/// Values that a later record has replaced or removed, with their keys.
pub type Replaced = Vec<(Vec<u8>, Value)>;

/// Everything in `data`, a damaged file, that can still be read: the good records in
/// their order, also those behind the damage. What a lost record set,
/// replaced or removed is as it was before it. Also every value that a later
/// record has replaced or removed. For files in which nobody removes
/// everything with a prefix ([`KvOp::DeletePrefix`]).
pub fn salvage(data: &[u8]) -> (BTreeMap<Vec<u8>, Value>, Replaced) {
    let (mut map, mut over, mut at) = (BTreeMap::new(), Vec::new(), 0);
    while at < data.len() {
        // (What nobody here writes isn't a record: somebody else can have
        // put those bytes into a value.)
        let good = |r: &(Vec<KvOp>, usize)| !r.0.iter().any(|o| matches!(o, KvOp::DeletePrefix(_)));
        match record_at(&data[at..]).filter(good) {
            Some((ops, len)) => {
                for op in &ops {
                    let (KvOp::Put(k, _) | KvOp::Delete(k) | KvOp::DeletePrefix(k)) = op;
                    over.extend(map.get(k).map(|v: &Value| (k.clone(), v.clone())));
                }
                apply(&mut map, ops);
                at += len;
            }
            // If a good one follows just where this one says that it ends,
            // only its text is damaged, and nothing in it is a record.
            None => at += bad_record(&data[at..]).unwrap_or(1),
        }
    }
    map.remove(ANEW);
    (map, over)
}

/// The same for a file in which records do that, when only values are wanted
/// that each stand for themselves: nothing is removed because of a prefix.
pub fn salvage_each(data: &[u8]) -> BTreeMap<Vec<u8>, Value> {
    let (mut map, mut at) = (BTreeMap::new(), 0);
    while at < data.len() {
        match record_at(&data[at..]) {
            Some((mut ops, len)) => {
                ops.retain(|o| !matches!(o, KvOp::DeletePrefix(_)));
                apply(&mut map, ops);
                at += len;
            }
            None => at += bad_record(&data[at..]).unwrap_or(1),
        }
    }
    map.remove(ANEW);
    map
}

/// The name of what says how long the file was when it was written anew.
const ANEW: &[u8] = b"";

fn written_anew(len: usize) -> Result<Vec<u8>, &'static str> {
    let len = (len as u64).to_le_bytes();
    encode_record(&[KvOp::Put(ANEW.to_vec(), len[..].into())])
}

fn size(k: &[u8], v: &[u8]) -> u64 {
    (k.len() + v.len() + 9) as u64
}

fn open_owner_only(path: &Path) -> std::io::Result<File> {
    let mut o = OpenOptions::new();
    o.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    o.open(path)
}

impl KvStore {
    /// Opens (or creates) the store at `path`. A torn last transaction is
    /// cut off and reported.
    pub fn open(path: &Path) -> Result<(KvStore, Option<Repair>), StoreError> {
        KvStore::open_if(path, |_, _| Ok(()))
    }

    /// The same, but before anything in the file is changed it asks: with
    /// everything up to the first record that isn't good, and with what is
    /// behind that. If the answer is no, the file stays as it is.
    pub fn open_if<E: From<StoreError>>(
        path: &Path,
        accept: impl FnOnce(&BTreeMap<Vec<u8>, Value>, End) -> Result<(), E>,
    ) -> Result<(KvStore, Option<Repair>), E> {
        let existed = path.exists();
        let mut file = open_owner_only(path).map_err(|e| StoreError::io(path, "open", e))?;
        if existed && let Ok(PrivacyCheck::Exposed(_)) = check_private(path) {
            make_private(path)?;
        }
        let len = file
            .metadata()
            .map_err(|e| StoreError::io(path, "read", e))?
            .len();
        let mut magic = Vec::new();
        Read::by_ref(&mut file)
            .take(MAGIC.len() as u64)
            .read_to_end(&mut magic)
            .map_err(|e| StoreError::io(path, "read", e))?;
        let mut repair = None;
        let mut map = BTreeMap::new();
        let mut kept = MAGIC.len() as u64;
        let mut most = 0;
        if magic.len() < MAGIC.len() {
            if !magic.is_empty() && !MAGIC.starts_with(&magic) {
                return Err(StoreError::NotAPoochLog(path.to_path_buf()).into());
            }
            accept(
                &map,
                if len == 0 {
                    End::Whole
                } else {
                    End::Interrupted
                },
            )?;
            if !magic.is_empty() {
                repair = Some(Repair {
                    dropped_bytes: magic.len() as u64,
                    kept_records: 0,
                    reason: "incomplete file header",
                });
            }
            file.set_len(0)
                .map_err(|e| StoreError::io(path, "reset", e))?;
            file.seek(SeekFrom::Start(0))
                .map_err(|e| StoreError::io(path, "seek in", e))?;
            file.write_all(MAGIC)
                .map_err(|e| StoreError::io(path, "write", e))?;
            file.sync_all()
                .map_err(|e| StoreError::io(path, "flush", e))?;
            if !existed && let Some(dir) = path.parent() {
                sync_dir(dir)?;
            }
        } else {
            if magic != MAGIC {
                return Err(StoreError::NotAPoochLog(path.to_path_buf()).into());
            }
            // One record after the other: the file can be several times as
            // long as what is live.
            let mut records = 0;
            let mut anew = 0;
            let mut stop = None;
            let mut end = End::Whole;
            let mut from = BufReader::new(&mut file);
            while kept < len {
                let next = next_record(&mut from, len - kept)
                    .map_err(|e| StoreError::io(path, "read", e))?;
                match next {
                    Ok((ops, size)) => {
                        if let [KvOp::Put(k, v)] = &ops[..]
                            && k == ANEW
                            && records == 0
                        {
                            anew = <[u8; 8]>::try_from(&v[..]).map_or(0, u64::from_le_bytes);
                        } else {
                            apply(&mut map, ops);
                        }
                        kept += (RECORD_HEADER + size) as u64;
                        most = most.max(RECORD_HEADER + size);
                        records += 1;
                    }
                    Err((why, cut)) => {
                        stop = Some(why);
                        let cut = cut
                            && only_zeros(&mut from)
                                .map_err(|e| StoreError::io(path, "read", e))?;
                        end = if cut { End::Interrupted } else { End::Damaged };
                        break;
                    }
                }
            }
            if kept < anew {
                end = End::InPart;
                stop = stop.or(Some("a part is missing"));
            }
            accept(&map, end)?;
            if let Some(reason) = stop {
                file.set_len(kept)
                    .map_err(|e| StoreError::io(path, "repair", e))?;
                file.sync_all()
                    .map_err(|e| StoreError::io(path, "flush", e))?;
                repair = Some(Repair {
                    dropped_bytes: len - kept,
                    kept_records: records,
                    reason,
                });
            }
        }
        file.seek(SeekFrom::End(0))
            .map_err(|e| StoreError::io(path, "seek in", e))?;
        let live = map.iter().map(|(k, v)| size(k, v)).sum();
        Ok((
            KvStore {
                path: path.to_path_buf(),
                file,
                map,
                file_len: kept,
                live,
                replaced: false,
                most,
                piece: CHUNK,
                #[cfg(test)]
                fail_once: false,
            },
            repair,
        ))
    }

    /// Sees to it that what is in the file now, and its name, are on the
    /// disk. Somebody who read them can't know that: they may be from a
    /// program that stopped before it had flushed them.
    pub fn flush(&self) -> Result<(), StoreError> {
        let done = self.file.sync_all();
        done.map_err(|e| StoreError::io(&self.path, "flush", e))?;
        sync_dir(self.path.parent().unwrap_or_else(|| Path::new(".")))
    }

    /// The file path.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The value at `key`.
    pub fn get(&self, key: &[u8]) -> Option<&[u8]> {
        self.map.get(key).map(|v| &v[..])
    }

    /// Every key and value, sorted by key.
    pub fn map(&self) -> &BTreeMap<Vec<u8>, Value> {
        &self.map
    }

    /// Keys and values starting with `prefix`, in key order.
    pub fn scan<'a>(&'a self, prefix: &'a [u8]) -> impl Iterator<Item = (&'a [u8], &'a [u8])> {
        self.map
            .range::<[u8], _>((Bound::Included(prefix), Bound::Unbounded))
            .take_while(move |(k, _)| k.starts_with(prefix))
            .map(|(k, v)| (k.as_slice(), &v[..]))
    }

    /// True if the store holds nothing.
    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    /// Applies `ops` as one transaction. On `Ok` they survive a crash; on
    /// `Err` none of them took effect, in memory or (after a restart) on
    /// disk. If there is much to write, the file is written anew
    /// ([`KvStore::commit_and_compact`]).
    pub fn commit(&mut self, ops: Vec<KvOp>) -> Result<(), StoreError> {
        if ops.is_empty() {
            return Ok(());
        }
        let len: usize = ops.iter().map(op_len).sum();
        if self.replaced || len > MOST_AT_ONCE {
            return self.commit_and_compact(ops);
        }
        let buf = encode_record(&ops).map_err(|what| self.corrupt(what))?;
        self.most = self.most.max(buf.len());
        let written = self
            .file
            .write_all(&buf)
            .and_then(|()| self.file.sync_data());
        if let Err(e) = written {
            // Leave the file as it was, so a later commit doesn't append
            // after a half-written record.
            let _ = self.file.set_len(self.file_len);
            let _ = self.file.seek(SeekFrom::End(0));
            return Err(StoreError::io(&self.path, "write", e));
        }
        self.file_len += buf.len() as u64;
        apply(&mut self.map, ops);
        self.live = self.map.iter().map(|(k, v)| size(k, v)).sum();
        // (`ops` are on the disk, whatever becomes of this. If it can't be
        // done now, a later commit tries again.)
        let _ = self.compact_over(4);
        Ok(())
    }

    /// So much goes into one record from now on when the file is written
    /// anew. One wrong byte costs a whole record ([`salvage`]).
    pub fn in_pieces_of(&mut self, bytes: usize) {
        self.piece = bytes;
    }

    /// Writes the file anew if it is more than `times` as long as what is
    /// live. That happens by itself at four times.
    /// If it fails, nothing is lost: everything committed is on the disk.
    pub fn compact_over(&mut self, times: u64) -> Result<(), StoreError> {
        if self.file_len > COMPACT_MIN && self.file_len > times * self.live {
            self.compact()?;
        }
        Ok(())
    }

    /// Like [`KvStore::commit`], but writes the file anew with only what is
    /// live afterwards: for when a secret was deleted, because `commit`
    /// leaves the old value in the file. There is no moment in which the
    /// deletion is on disk and the old value still in the file.
    pub fn commit_and_compact(&mut self, ops: Vec<KvOp>) -> Result<(), StoreError> {
        let mut map = self.map.clone();
        apply(&mut map, ops);
        let before = std::mem::replace(&mut self.map, map);
        if let Err(e) = self.compact() {
            self.map = before;
            return Err(e);
        }
        self.live = self.map.iter().map(|(k, v)| size(k, v)).sum();
        Ok(())
    }

    /// Rewrites the file with only the live data (atomically), a few
    /// megabytes at a time. The records come in the order of their keys; the
    /// file of the private messages relies on that.
    pub fn compact(&mut self) -> Result<(), StoreError> {
        let mut written = MAGIC.len();
        let mut most = self.most;
        let map = &self.map;
        replace(&self.path, Privacy::OwnerOnly, |file| {
            file.write_all(MAGIC)?;
            let first = written_anew(0).map_err(std::io::Error::other)?;
            file.write_all(&first)?;
            written += first.len();
            let mut flush = |chunk: &mut Vec<KvOp>| {
                if !chunk.is_empty() {
                    let record = encode_record(chunk).map_err(std::io::Error::other)?;
                    file.write_all(&record)?;
                    written += record.len();
                    most = most.max(record.len());
                    chunk.clear();
                }
                Ok::<(), std::io::Error>(())
            };
            let mut chunk: Vec<KvOp> = Vec::new();
            let mut chunk_len = 0usize;
            for (k, v) in map {
                let op = KvOp::Put(k.clone(), v.clone());
                if chunk_len + op_len(&op) > self.piece {
                    flush(&mut chunk)?;
                    chunk_len = 0;
                }
                chunk_len += op_len(&op);
                chunk.push(op);
            }
            flush(&mut chunk)?;
            let first = written_anew(written).map_err(std::io::Error::other)?;
            file.seek(SeekFrom::Start(MAGIC.len() as u64))?;
            file.write_all(&first)
        })?;
        self.most = most;
        // From here on `self.file` is the old one, which has no name.
        self.replaced = true;
        #[cfg(test)]
        if std::mem::take(&mut self.fail_once) {
            return Err(self.corrupt("a test"));
        }
        sync_dir(self.path.parent().unwrap_or_else(|| Path::new(".")))?;
        let mut file =
            open_owner_only(&self.path).map_err(|e| StoreError::io(&self.path, "open", e))?;
        file.seek(SeekFrom::End(0))
            .map_err(|e| StoreError::io(&self.path, "seek in", e))?;
        self.file = file;
        self.replaced = false;
        self.file_len = written as u64;
        Ok(())
    }

    /// The longest record put together so far, to write or to read it
    /// (tests).
    #[doc(hidden)]
    pub fn most_at_once(&self) -> usize {
        self.most
    }

    /// Bytes in the file now (for tests and doctor).
    pub fn file_len(&self) -> u64 {
        self.file_len
    }

    fn corrupt(&self, what: &str) -> StoreError {
        StoreError::Corrupt {
            path: self.path.clone(),
            what: what.into(),
        }
    }
}

fn apply(map: &mut BTreeMap<Vec<u8>, Value>, ops: Vec<KvOp>) {
    for op in ops {
        match op {
            KvOp::Put(k, v) => {
                map.insert(k, v);
            }
            KvOp::Delete(k) => {
                map.remove(&k);
            }
            KvOp::DeletePrefix(p) => {
                let doomed: Vec<Vec<u8>> = map
                    .range::<[u8], _>((Bound::Included(p.as_slice()), Bound::Unbounded))
                    .take_while(|(k, _)| k.starts_with(&p))
                    .map(|(k, _)| k.clone())
                    .collect();
                for k in doomed {
                    map.remove(&k);
                }
            }
        }
    }
}

/// Applies `ops` to a plain map, as [`KvStore::commit`] would (for
/// callers that keep a copy).
pub fn apply_ops(map: &mut BTreeMap<Vec<u8>, Value>, ops: Vec<KvOp>) {
    apply(map, ops);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Asked to, it keeps the file closer to what is live, and loses nothing.
    #[test]
    fn a_file_is_written_anew_when_asked() {
        let (_d, p) = scratch();
        let (mut kv, _) = KvStore::open(&p).unwrap();
        let value = |n: u8| Value::from(vec![n; 1 << 20]);
        for n in 0..3 {
            kv.commit(vec![KvOp::Put(b"a".to_vec(), value(n))]).unwrap();
        }
        assert!(kv.file_len() > 3 << 20);
        kv.compact_over(2).unwrap();
        assert!(kv.file_len() < 2 << 20);
        drop(kv);
        let (kv, repair) = KvStore::open(&p).unwrap();
        assert!(repair.is_none());
        assert_eq!(kv.map()[&b"a"[..]], value(2));
    }

    /// However much there is, no more than a few megabytes of it are put
    /// together at once to write or to read it: what is in memory is there
    /// already, once.
    #[test]
    fn saving_and_opening_take_little_besides_the_values() {
        let (_d, p) = scratch();
        let (mut kv, _) = KvStore::open(&p).unwrap();
        let values = |round: u8| {
            let put = |i: u8| KvOp::Put(vec![i], vec![round; 1 << 20].into());
            (0..40).map(put).collect::<Vec<_>>()
        };
        kv.commit(values(1)).unwrap();
        kv.commit(vec![KvOp::Put(vec![7], vec![2; 1 << 20].into())])
            .unwrap();
        kv.commit_and_compact(values(3)).unwrap();
        kv.compact().unwrap();
        assert!(kv.most_at_once() <= MOST_AT_ONCE + 100, "writing");
        drop(kv);
        let (kv, _) = KvStore::open(&p).unwrap();
        assert!(kv.most_at_once() <= MOST_AT_ONCE + 100, "reading");
        assert_eq!(kv.map().len(), 40);
        assert!(kv.map().values().all(|v| v[..] == [3; 1 << 20]));
    }

    /// One wrong byte, wherever it is in the last record: what was saved
    /// before it is there, and nothing of that record.
    #[test]
    fn a_damaged_record_is_never_believed() {
        let (_d, p) = scratch();
        let (mut kv, _) = KvStore::open(&p).unwrap();
        kv.commit(vec![put("a", "1")]).unwrap();
        let good = std::fs::metadata(&p).unwrap().len() as usize;
        kv.commit(vec![put("b", "secret")]).unwrap();
        drop(kv);
        let whole = std::fs::read(&p).unwrap();
        for i in good..whole.len() {
            let mut bad = whole.clone();
            bad[i] ^= 1;
            std::fs::write(&p, bad).unwrap();
            let (kv, repair) = KvStore::open(&p).unwrap();
            assert_eq!(kv.map().len(), 1, "byte {i}");
            assert_eq!(kv.get(b"a"), Some(&b"1"[..]));
            let repair = repair.unwrap();
            assert_eq!(repair.kept_records, 1);
            assert_eq!(repair.dropped_bytes, (whole.len() - good) as u64);
            assert_eq!(std::fs::metadata(&p).unwrap().len(), good as u64);
        }
    }

    /// A file that was just written anew is whole or damaged, never
    /// interrupted: it took the place of the old one when all of it was
    /// there. That holds for every byte and every cut, also between two
    /// records.
    #[test]
    fn a_file_written_anew_was_never_interrupted() {
        let (_d, p) = scratch();
        let (mut kv, _) = KvStore::open(&p).unwrap();
        kv.in_pieces_of(40);
        kv.commit(vec![
            put("a", "1"),
            put("b", &"2".repeat(50)),
            put("c", "3"),
        ])
        .unwrap();
        kv.compact().unwrap();
        let anew = kv.file_len() as usize;
        kv.commit(vec![put("d", "4")]).unwrap();
        assert_eq!(kv.map().len(), 4);
        drop(kv);
        let whole = std::fs::read(&p).unwrap();
        let ask = |bytes: &[u8]| {
            std::fs::write(&p, bytes).unwrap();
            let mut said = None;
            let no = KvStore::open_if(&p, |map, end| {
                said = Some((map.len(), end));
                Err(StoreError::NotAPoochLog(p.clone()))
            });
            assert!(no.is_err());
            said.unwrap()
        };
        assert_eq!(ask(&whole), (4, End::Whole));
        assert_eq!(ask(&whole[..anew]), (3, End::Whole));
        // (Where it says how long it is, a cut looks like one in a new file:
        // then there is nothing in front of it.)
        for cut in 9..anew {
            let (n, end) = ask(&whole[..cut]);
            assert!(
                end == End::InPart
                    || (end, n) == (End::Damaged, 0)
                    || (end, n) == (End::Interrupted, 0),
                "{cut}"
            );
        }
        for at in 8..anew {
            let mut bad = whole[..anew].to_vec();
            bad[at] ^= 0x10;
            let (n, end) = ask(&bad);
            assert!(
                end == End::InPart
                    || (end, n) == (End::Damaged, 0)
                    || (end, n) == (End::Interrupted, 0),
                "{at}"
            );
        }
        for cut in anew + 1..whole.len() {
            assert_eq!(ask(&whole[..cut]), (3, End::Interrupted), "{cut}");
        }
        // What is only for the file itself is nobody else's business.
        std::fs::write(&p, &whole).unwrap();
        let (kv, repair) = KvStore::open(&p).unwrap();
        assert!(repair.is_none());
        let names: Vec<_> = kv.map().keys().cloned().collect();
        assert_eq!(names, [b"a", b"b", b"c", b"d"]);
        let (all, _) = salvage(&whole);
        assert_eq!(all.into_keys().collect::<Vec<_>>(), names);
    }

    /// Whoever asks first can leave a file as it is, and is told whether
    /// the end looks like a write that was interrupted.
    #[test]
    fn a_file_isnt_cut_if_the_answer_is_no() {
        let (_d, p) = scratch();
        let mut ends = vec![0];
        {
            let (mut kv, _) = KvStore::open(&p).unwrap();
            for k in ["a", "b", "c"] {
                kv.commit(vec![put(k, "1")]).unwrap();
                ends.push(kv.file_len() as usize);
            }
        }
        let whole = std::fs::read(&p).unwrap();
        let ask = |bytes: &[u8]| {
            std::fs::write(&p, bytes).unwrap();
            let mut said = None;
            let no = KvStore::open_if(&p, |map, end| {
                said = Some((map.len(), end));
                Err(StoreError::NotAPoochLog(p.clone()))
            });
            assert!(no.is_err());
            assert_eq!(std::fs::read(&p).unwrap(), bytes);
            said
        };
        assert_eq!(ask(&whole), Some((3, End::Whole)));
        assert_eq!(ask(&whole[..3]), Some((0, End::Interrupted)));
        for cut in ends[2] + 1..ends[3] {
            assert_eq!(ask(&whole[..cut]), Some((2, End::Interrupted)), "{cut}");
            let mut zeros = whole[..cut].to_vec();
            zeros.resize(whole.len() + 9000, 0);
            assert_eq!(ask(&zeros), Some((2, End::Interrupted)), "{cut}");
        }
        // In the middle there are good ones behind it.
        for at in ends[1]..ends[2] {
            let mut bad = whole.clone();
            bad[at] ^= 1;
            let (n, end) = ask(&bad).unwrap();
            // (With a wrong length it looks as if it went on beyond the end.)
            let long = (at - ends[1]) < 4;
            assert!(n == 1 && (end == End::Damaged || long), "{at}");
            let there: Vec<_> = salvage(&std::fs::read(&p).unwrap()).0.into_keys().collect();
            assert_eq!(there, [b"a", b"c"], "{at}");
            assert_eq!(std::fs::read(&p).unwrap(), bad);
        }
        let mut bad = whole.clone();
        bad[2] ^= 1;
        assert_eq!(ask(&bad), None);
        assert_eq!(salvage(&std::fs::read(&p).unwrap()).0.len(), 3);
        std::fs::remove_file(&p).unwrap();
        assert!(salvage(&[]).0.is_empty() && !p.exists());
    }

    /// What somebody hands over is shared with them, not copied.
    #[test]
    fn a_value_is_held_once() {
        let (_d, p) = scratch();
        let (mut kv, _) = KvStore::open(&p).unwrap();
        let v: Value = vec![1; 1000].into();
        kv.commit(vec![KvOp::Put(b"a".to_vec(), v.clone())])
            .unwrap();
        kv.compact().unwrap();
        kv.commit_and_compact(vec![put("b", "1")]).unwrap();
        assert!(Arc::ptr_eq(&v, &kv.map()[&b"a"[..]]));
        // And is gone when nobody needs it any more.
        kv.commit(vec![KvOp::Delete(b"a".to_vec())]).unwrap();
        assert_eq!(Arc::strong_count(&v), 1);
    }

    fn put(k: &str, v: &str) -> KvOp {
        KvOp::Put(k.as_bytes().to_vec(), v.as_bytes().into())
    }

    fn scratch() -> (tempfile::TempDir, PathBuf) {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("state.kv");
        (d, p)
    }

    #[test]
    fn round_trip_across_reopen() {
        let (_d, p) = scratch();
        {
            let (mut kv, r) = KvStore::open(&p).unwrap();
            assert!(r.is_none() && kv.is_empty());
            kv.commit(vec![put("a/1", "x"), put("a/2", "y"), put("b", "z")])
                .unwrap();
            kv.commit(vec![KvOp::Delete(b"b".to_vec()), put("a/1", "x2")])
                .unwrap();
        }
        let (kv, r) = KvStore::open(&p).unwrap();
        assert!(r.is_none());
        assert_eq!(kv.get(b"a/1"), Some(&b"x2"[..]));
        assert_eq!(kv.get(b"b"), None);
        let a: Vec<_> = kv.scan(b"a/").map(|(k, _)| k.to_vec()).collect();
        assert_eq!(a, vec![b"a/1".to_vec(), b"a/2".to_vec()]);
    }

    #[test]
    fn delete_prefix_removes_only_that_prefix() {
        let (_d, p) = scratch();
        let (mut kv, _) = KvStore::open(&p).unwrap();
        kv.commit(vec![
            put("g/1/a", "1"),
            put("g/1/b", "2"),
            put("g/2/a", "3"),
        ])
        .unwrap();
        kv.commit(vec![
            KvOp::DeletePrefix(b"g/1/".to_vec()),
            put("g/1/c", "4"),
        ])
        .unwrap();
        drop(kv);
        let (kv, _) = KvStore::open(&p).unwrap();
        let keys: Vec<_> = kv.map().keys().cloned().collect();
        assert_eq!(keys, vec![b"g/1/c".to_vec(), b"g/2/a".to_vec()]);
    }

    /// Every cut of the file lands on a whole number of transactions: a
    /// torn transaction is rolled back entirely, never half-applied.
    #[test]
    fn a_torn_transaction_is_rolled_back_whole() {
        let (_d, p) = scratch();
        let txns = vec![
            vec![put("k1", "one"), put("k2", "two")],
            vec![
                put("k1", "uno"),
                KvOp::Delete(b"k2".to_vec()),
                put("k3", "tre"),
            ],
            vec![KvOp::DeletePrefix(b"k".to_vec()), put("z", "end")],
        ];
        let mut ends = vec![MAGIC.len()];
        let mut states = vec![BTreeMap::new()];
        {
            let (mut kv, _) = KvStore::open(&p).unwrap();
            for t in &txns {
                kv.commit(t.clone()).unwrap();
                ends.push(kv.file_len() as usize);
                states.push(kv.map().clone());
            }
        }
        let full = std::fs::read(&p).unwrap();
        for cut in MAGIC.len()..=full.len() {
            std::fs::write(&p, &full[..cut]).unwrap();
            let (kv, repair) = KvStore::open(&p).unwrap();
            let whole = ends.iter().filter(|&&e| e <= cut).count() - 1;
            assert_eq!(kv.map(), &states[whole], "cut at {cut}");
            assert_eq!(repair.is_some(), !ends.contains(&cut), "cut at {cut}");
            assert_eq!(std::fs::metadata(&p).unwrap().len() as usize, ends[whole]);
        }
    }

    #[test]
    fn compaction_keeps_the_live_map_and_shrinks_the_file() {
        let (_d, p) = scratch();
        let (mut kv, _) = KvStore::open(&p).unwrap();
        let big = "v".repeat(64 << 10);
        for i in 0..40 {
            kv.commit(vec![put("hot", &format!("{i}{big}")), put("cold", "c")])
                .unwrap();
        }
        // Compaction ran on its own along the way.
        assert!(kv.file_len() < 40 * (64 << 10), "{}", kv.file_len());
        let before = kv.map().clone();
        kv.compact().unwrap();
        drop(kv);
        let (kv, r) = KvStore::open(&p).unwrap();
        assert!(r.is_none());
        assert_eq!(kv.map(), &before);
        let names: Vec<_> = std::fs::read_dir(p.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names.len(), 1, "no temporary files left: {names:?}");
    }

    /// A group's state for each of many channels, all in one save: more than
    /// one record of the file holds. It is written anew then, in pieces, and
    /// still in one go.
    #[test]
    fn a_transaction_larger_than_a_record_is_written_too() {
        let (_d, p) = scratch();
        let (mut kv, _) = KvStore::open(&p).unwrap();
        kv.commit(vec![put("old", "1"), put("stays", "2")]).unwrap();
        let big = Value::from(vec![7; 4 << 20]);
        let name = |i: usize| format!("big/{i:02}").into_bytes();
        let n = MAX_TXN / big.len() + 1;
        let mut ops = vec![KvOp::Delete(b"old".to_vec())];
        ops.extend((0..n).map(|i| KvOp::Put(name(i), big.clone())));
        kv.commit(ops).unwrap();
        kv.commit(vec![put("later", "3")]).unwrap();
        let live = kv.map().clone();
        assert_eq!(live.len(), n + 2);
        drop(kv);
        let (kv, r) = KvStore::open(&p).unwrap();
        assert!(r.is_none());
        assert!(*kv.map() == live);
        assert_eq!(kv.get(b"old"), None);
    }

    #[test]
    fn a_deleted_secret_is_gone_from_the_file() {
        let (_d, p) = scratch();
        let (mut kv, _) = KvStore::open(&p).unwrap();
        let there = |what: &str| {
            let data = std::fs::read(&p).unwrap();
            data.windows(what.len()).any(|w| w == what.as_bytes())
        };
        kv.commit(vec![put("old", "first secret"), put("b", "1")])
            .unwrap();
        kv.commit(vec![put("old", "second secret")]).unwrap();
        assert!(there("first secret") && there("second secret"));
        kv.commit_and_compact(vec![KvOp::Delete(b"old".to_vec()), put("b", "2")])
            .unwrap();
        assert!(!there("first secret") && !there("second secret"));
        // And it goes on from there.
        kv.commit(vec![put("c", "3")]).unwrap();
        let live = kv.map().clone();
        assert_eq!(live.len(), 2);
        drop(kv);
        let (kv, r) = KvStore::open(&p).unwrap();
        assert!(r.is_none());
        assert_eq!(kv.map(), &live);
        assert_eq!(kv.get(b"b"), Some(&b"2"[..]));
    }

    /// The new file is there, and then something fails: what is committed
    /// later must go into it, and not into the old one, which is deleted.
    #[test]
    fn a_failure_after_the_file_was_replaced_loses_nothing_later() {
        for way in 0..4 {
            let (_d, p) = scratch();
            let (mut kv, _) = KvStore::open(&p).unwrap();
            kv.commit(vec![put("a", "1")]).unwrap();
            kv.fail_once = true;
            match way {
                0 => assert!(kv.compact().is_err()),
                1 => assert!(kv.commit_and_compact(vec![put("a", "2")]).is_err()),
                // When asked to keep the file short.
                2 => {
                    for _ in 0..3 {
                        let big = vec![7; COMPACT_MIN as usize / 2].into();
                        kv.commit(vec![KvOp::Put(b"big".to_vec(), big)]).unwrap();
                    }
                    assert!(kv.compact_over(2).is_err());
                    kv.commit(vec![KvOp::Delete(b"big".to_vec())]).unwrap();
                }
                // It compacts by itself. What was committed is there, so
                // that isn't a failure.
                _ => {
                    for _ in 0..5 {
                        let big = vec![7; COMPACT_MIN as usize / 4].into();
                        kv.commit(vec![KvOp::Put(b"big".to_vec(), big)]).unwrap();
                    }
                    kv.commit(vec![KvOp::Delete(b"big".to_vec())]).unwrap();
                    assert!(!kv.fail_once, "it hasn't compacted");
                }
            }
            kv.commit(vec![put("b", "3")]).unwrap();
            let live = kv.map().clone();
            assert_eq!(live.len(), 2);
            drop(kv);
            let (kv, r) = KvStore::open(&p).unwrap();
            assert!(r.is_none());
            assert_eq!(kv.map(), &live, "{way}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn the_file_is_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let (_d, p) = scratch();
        let (mut kv, _) = KvStore::open(&p).unwrap();
        kv.commit(vec![put("secret", "s")]).unwrap();
        assert_eq!(check_private(&p).unwrap(), PrivacyCheck::Private);
        kv.compact().unwrap();
        assert_eq!(check_private(&p).unwrap(), PrivacyCheck::Private);
        drop(kv);
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o644)).unwrap();
        let _ = KvStore::open(&p).unwrap();
        assert_eq!(check_private(&p).unwrap(), PrivacyCheck::Private);
    }

    #[test]
    fn foreign_files_are_left_alone() {
        let (_d, p) = scratch();
        std::fs::write(&p, b"not a pooch file at all").unwrap();
        assert!(matches!(
            KvStore::open(&p),
            Err(StoreError::NotAPoochLog(_))
        ));
        assert_eq!(std::fs::read(&p).unwrap(), b"not a pooch file at all");
    }

    #[test]
    fn garbage_inside_a_good_frame_is_cut_off() {
        let (_d, p) = scratch();
        {
            let (mut kv, _) = KvStore::open(&p).unwrap();
            kv.commit(vec![put("a", "1")]).unwrap();
        }
        // A well-framed record whose transaction is not readable.
        let mut data = std::fs::read(&p).unwrap();
        crate::log::frame_max(&[9, 9, 9], MAX_TXN, &mut data).unwrap();
        std::fs::write(&p, &data).unwrap();
        let (kv, r) = KvStore::open(&p).unwrap();
        assert_eq!(kv.get(b"a"), Some(&b"1"[..]));
        assert_eq!(r.unwrap().reason, "unreadable transaction");
    }
}
