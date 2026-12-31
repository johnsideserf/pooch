//! The append-only entry log.
//!
//! ## File format
//!
//! ```text
//! header  = "POOCHLG1"                        (8 bytes)
//! record  = len:u32le  check:[u8; 8]  bytes   (len bytes)
//! check   = BLAKE3(len_le || bytes)[0..8]
//! ```
//!
//! Records are only ever appended. A batch is written in one `write_all`
//! and then `fsync`ed; [`EntryLog::append`] returns only after that, so a
//! caller that sends an entry to the network after `append` returns never
//! sends something it could forget.
//!
//! A crash during a write can leave a torn last record: a short length, a
//! short body, or a checksum mismatch. [`FileLog::open`] stops at the first
//! record that does not check out, truncates the file there (and `fsync`s),
//! and reports what it dropped in [`Repair`]. Everything dropped was
//! written after the last completed `append`, so nothing a caller was told
//! is durable is ever lost. (Damage in the middle of the file from a bad
//! disk is treated the same way; the entries after it are refetched from
//! the community by sync.)
//!
//! The log may hold duplicates; the entry store above it ignores them.

use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use crate::StoreError;
use crate::files::sync_dir;

const MAGIC: &[u8; 8] = b"POOCHLG1";
pub(crate) const RECORD_HEADER: usize = 4 + 8;
/// The largest record accepted. Entries are at most one sync frame
/// (30 KiB); anything far larger is corruption.
pub const MAX_RECORD: usize = 1 << 20;

/// An append-only, crash-safe log of encoded entries.
pub trait EntryLog: Send {
    /// Appends a batch. On `Ok`, every record in it survives a crash.
    fn append(&mut self, records: &[&[u8]]) -> Result<(), StoreError>;

    /// Number of records appended or loaded so far.
    fn len(&self) -> usize;

    /// True if the log holds no records.
    fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// What opening a log found.
#[derive(Debug)]
pub struct Opened<L> {
    /// The log, ready to append to.
    pub log: L,
    /// The records, in the order they were written.
    pub records: Vec<Vec<u8>>,
    /// Set if a torn or damaged tail was cut off.
    pub repair: Option<Repair>,
}

/// A torn or damaged tail that [`FileLog::open`] cut off.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Repair {
    /// Bytes removed from the end of the file.
    pub dropped_bytes: u64,
    /// Records kept.
    pub kept_records: usize,
    /// Why the first dropped record failed.
    pub reason: &'static str,
}

fn check(len: u32, bytes: &[u8]) -> [u8; 8] {
    let mut buf = Vec::with_capacity(4 + bytes.len());
    buf.extend_from_slice(&len.to_le_bytes());
    buf.extend_from_slice(bytes);
    let h = pooch_crypto::hash_blake3(&buf);
    let mut out = [0u8; 8];
    out.copy_from_slice(&h.0[..8]);
    out
}

fn frame(record: &[u8], out: &mut Vec<u8>) -> Result<(), &'static str> {
    frame_max(record, MAX_RECORD, out)
}

/// Frames one record (length, checksum, bytes) into `out`.
pub(crate) fn frame_max(record: &[u8], max: usize, out: &mut Vec<u8>) -> Result<(), &'static str> {
    if record.len() > max {
        return Err("record too large");
    }
    let len = u32::try_from(record.len()).map_err(|_| "record too large")?;
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(&check(len, record));
    out.extend_from_slice(record);
    Ok(())
}

/// Parses records from `data` (after the header). Returns the records, the
/// byte length of the good prefix, and why parsing stopped early, if it did.
fn parse(data: &[u8]) -> (Vec<Vec<u8>>, usize, Option<&'static str>) {
    let (records, good, why) = parse_max(data, MAX_RECORD);
    (records.into_iter().map(<[u8]>::to_vec).collect(), good, why)
}

/// [`parse`] with a given record size limit.
pub(crate) fn parse_max(data: &[u8], max: usize) -> (Vec<&[u8]>, usize, Option<&'static str>) {
    let mut records = Vec::new();
    let mut at = 0usize;
    while at < data.len() {
        let rest = &data[at..];
        if rest.len() < RECORD_HEADER {
            return (records, at, Some("incomplete record header"));
        }
        let mut len_bytes = [0u8; 4];
        len_bytes.copy_from_slice(&rest[..4]);
        let len32 = u32::from_le_bytes(len_bytes);
        let len = usize::try_from(len32).unwrap_or(usize::MAX);
        if len > max {
            return (records, at, Some("impossible record length"));
        }
        if rest.len() < RECORD_HEADER + len {
            return (records, at, Some("incomplete record"));
        }
        let body = &rest[RECORD_HEADER..RECORD_HEADER + len];
        if rest[4..RECORD_HEADER] != check(len32, body) {
            return (records, at, Some("checksum mismatch"));
        }
        records.push(body);
        at += RECORD_HEADER + len;
    }
    (records, at, None)
}

/// An [`EntryLog`] in a file.
#[derive(Debug)]
pub struct FileLog {
    path: PathBuf,
    file: File,
    count: usize,
}

impl FileLog {
    /// Opens (or creates) the log at `path`, cutting off a torn tail.
    pub fn open(path: &Path) -> Result<Opened<FileLog>, StoreError> {
        let existed = path.exists();
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)
            .map_err(|e| StoreError::io(path, "open", e))?;
        let mut data = Vec::new();
        file.read_to_end(&mut data)
            .map_err(|e| StoreError::io(path, "read", e))?;

        let mut repair = None;
        let records = if data.len() < MAGIC.len() {
            // New, or a crash before the header was complete.
            if !data.is_empty() && !MAGIC.starts_with(&data) {
                return Err(StoreError::NotAPoochLog(path.to_path_buf()));
            }
            if !data.is_empty() {
                repair = Some(Repair {
                    dropped_bytes: data.len() as u64,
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
            Vec::new()
        } else {
            if &data[..MAGIC.len()] != MAGIC {
                return Err(StoreError::NotAPoochLog(path.to_path_buf()));
            }
            let (records, good, why) = parse(&data[MAGIC.len()..]);
            if let Some(reason) = why {
                let keep = (MAGIC.len() + good) as u64;
                file.set_len(keep)
                    .map_err(|e| StoreError::io(path, "repair", e))?;
                file.sync_all()
                    .map_err(|e| StoreError::io(path, "flush", e))?;
                repair = Some(Repair {
                    dropped_bytes: data.len() as u64 - keep,
                    kept_records: records.len(),
                    reason,
                });
            }
            records
        };
        file.seek(SeekFrom::End(0))
            .map_err(|e| StoreError::io(path, "seek in", e))?;
        Ok(Opened {
            log: FileLog {
                path: path.to_path_buf(),
                file,
                count: records.len(),
            },
            records,
            repair,
        })
    }

    /// Reads and checks a log without changing it (for diagnostics).
    /// Returns the number of good records and the damage, if any.
    pub fn inspect(path: &Path) -> Result<(usize, Option<Repair>), StoreError> {
        let data = std::fs::read(path).map_err(|e| StoreError::io(path, "read", e))?;
        if data.len() < MAGIC.len() {
            let repair = (!data.is_empty()).then_some(Repair {
                dropped_bytes: data.len() as u64,
                kept_records: 0,
                reason: "incomplete file header",
            });
            return Ok((0, repair));
        }
        if &data[..MAGIC.len()] != MAGIC {
            return Err(StoreError::NotAPoochLog(path.to_path_buf()));
        }
        let (records, good, why) = parse(&data[MAGIC.len()..]);
        let repair = why.map(|reason| Repair {
            dropped_bytes: (data.len() - MAGIC.len() - good) as u64,
            kept_records: records.len(),
            reason,
        });
        Ok((records.len(), repair))
    }

    /// The file path.
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl EntryLog for FileLog {
    fn append(&mut self, records: &[&[u8]]) -> Result<(), StoreError> {
        if records.is_empty() {
            return Ok(());
        }
        let mut buf = Vec::new();
        for r in records {
            frame(r, &mut buf).map_err(|what| StoreError::Corrupt {
                path: self.path.clone(),
                what: what.into(),
            })?;
        }
        // A half-written record would take everything after it away at the
        // next start.
        let end = |e| StoreError::io(&self.path, "seek in", e);
        let at = self.file.stream_position().map_err(end)?;
        let written = self.file.write_all(&buf);
        if let Err(e) = written.and_then(|()| self.file.sync_data()) {
            let _ = self.file.set_len(at);
            let _ = self.file.seek(SeekFrom::Start(at));
            return Err(StoreError::io(&self.path, "write", e));
        }
        self.count += records.len();
        Ok(())
    }

    fn len(&self) -> usize {
        self.count
    }
}

/// An [`EntryLog`] in memory (tests and simulations).
#[derive(Clone, Debug, Default)]
pub struct MemLog {
    /// The records.
    pub records: Vec<Vec<u8>>,
}

impl EntryLog for MemLog {
    fn append(&mut self, records: &[&[u8]]) -> Result<(), StoreError> {
        self.records.extend(records.iter().map(|r| r.to_vec()));
        Ok(())
    }

    fn len(&self) -> usize {
        self.records.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join(format!("{name}.log"));
        (dir, p)
    }

    fn records(n: usize) -> Vec<Vec<u8>> {
        (0..n).map(|i| vec![i as u8; 10 + i * 7]).collect()
    }

    fn append_all(log: &mut FileLog, rs: &[Vec<u8>]) {
        let refs: Vec<&[u8]> = rs.iter().map(Vec::as_slice).collect();
        log.append(&refs).unwrap();
    }

    #[test]
    fn round_trip_across_reopen() {
        let (_d, p) = scratch("round");
        let rs = records(5);
        {
            let o = FileLog::open(&p).unwrap();
            assert!(o.records.is_empty() && o.repair.is_none());
            let mut log = o.log;
            append_all(&mut log, &rs[..3]);
            append_all(&mut log, &rs[3..]);
            assert_eq!(log.len(), 5);
        }
        let o = FileLog::open(&p).unwrap();
        assert_eq!(o.records, rs);
        assert!(o.repair.is_none());
        assert_eq!(o.log.len(), 5);
    }

    #[test]
    fn every_truncation_of_the_tail_is_detected_and_recovered() {
        let (_d, p) = scratch("trunc");
        let rs = records(4);
        {
            let mut log = FileLog::open(&p).unwrap().log;
            append_all(&mut log, &rs);
        }
        let full = std::fs::read(&p).unwrap();
        // Where each record ends, so we know how many survive a cut.
        let mut ends = vec![MAGIC.len()];
        for r in &rs {
            ends.push(ends[ends.len() - 1] + RECORD_HEADER + r.len());
        }
        for cut in MAGIC.len()..full.len() {
            std::fs::write(&p, &full[..cut]).unwrap();
            let o = FileLog::open(&p).unwrap();
            let kept = ends.iter().filter(|&&e| e <= cut).count() - 1;
            assert_eq!(o.records, rs[..kept], "cut at {cut}");
            let torn = !ends.contains(&cut);
            assert_eq!(o.repair.is_some(), torn, "cut at {cut}");
            // The file is now exactly the good prefix, and appendable.
            assert_eq!(std::fs::metadata(&p).unwrap().len() as usize, ends[kept]);
            let mut log = o.log;
            append_all(&mut log, &rs[kept..]);
            drop(log);
            let again = FileLog::open(&p).unwrap();
            assert_eq!(again.records, rs, "cut at {cut}");
            assert!(again.repair.is_none());
            drop(again);
            std::fs::write(&p, &full).unwrap();
        }
    }

    #[test]
    fn a_flipped_byte_in_the_last_record_is_cut_off() {
        let (_d, p) = scratch("flip");
        let rs = records(3);
        {
            let mut log = FileLog::open(&p).unwrap().log;
            append_all(&mut log, &rs);
        }
        let mut data = std::fs::read(&p).unwrap();
        let last = data.len() - 1;
        data[last] ^= 0x40;
        std::fs::write(&p, &data).unwrap();
        let (good, damage) = FileLog::inspect(&p).unwrap();
        assert_eq!(good, 2);
        assert_eq!(damage.as_ref().map(|r| r.reason), Some("checksum mismatch"));
        let o = FileLog::open(&p).unwrap();
        assert_eq!(o.records, rs[..2]);
        let r = o.repair.unwrap();
        assert_eq!(r.kept_records, 2);
        assert_eq!(r.dropped_bytes as usize, RECORD_HEADER + rs[2].len());
    }

    #[test]
    fn torn_header_is_rewritten_and_foreign_files_are_left_alone() {
        let (_d, p) = scratch("header");
        std::fs::write(&p, b"POOC").unwrap();
        let o = FileLog::open(&p).unwrap();
        assert!(o.records.is_empty());
        assert_eq!(o.repair.unwrap().reason, "incomplete file header");
        assert_eq!(std::fs::read(&p).unwrap(), MAGIC);

        let (_e, q) = scratch("foreign");
        std::fs::write(&q, b"hello, this is my diary").unwrap();
        assert!(matches!(
            FileLog::open(&q),
            Err(StoreError::NotAPoochLog(_))
        ));
        assert_eq!(std::fs::read(&q).unwrap(), b"hello, this is my diary");
    }

    #[test]
    fn impossible_length_is_treated_as_damage() {
        let (_d, p) = scratch("len");
        let mut data = MAGIC.to_vec();
        data.extend_from_slice(&u32::MAX.to_le_bytes());
        data.extend_from_slice(&[0u8; 20]);
        std::fs::write(&p, &data).unwrap();
        let o = FileLog::open(&p).unwrap();
        assert!(o.records.is_empty());
        assert_eq!(o.repair.unwrap().reason, "impossible record length");
    }

    #[test]
    fn mem_log_matches_the_contract() {
        let mut m = MemLog::default();
        assert!(m.is_empty());
        m.append(&[b"a", b"bc"]).unwrap();
        assert_eq!(m.len(), 2);
        assert_eq!(m.records[1], b"bc");
    }
}
