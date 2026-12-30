//! The pieces of files, on disk.
//!
//! ```text
//! files/
//!   <file ID>/
//!     manifest   the encoded manifest (its hash is the folder's name)
//!     pages      chunk hashes, page after page
//!     data       sealed chunks, each at its place
//!     have       which pages and chunks are here, whose, since when
//!   tmp-<random>/  a file being staged; swept away on open
//! ```
//!
//! - A piece is checked against its hash before it is written, and again
//!   each time it is read. A piece that went bad on disk counts as missing.
//! - `have` is written only after the pieces it lists were flushed, so
//!   after a crash it never promises too much. A crash costs at most the
//!   last [`FLUSH_EVERY`] pieces.
//! - Only encrypted bytes are ever stored here.
//!
//! [`Reader`] and [`Staged`] work without the store, so the slow parts
//! (reading, encrypting, copying a large file) can run on another thread
//! while the store keeps serving.

use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use pooch_crypto::{Hash, hash_blake3};
use pooch_store::files::{Privacy, create_dir_private, read_optional, sync_dir, write_atomic};
use pooch_wire::file::{
    CHUNK, FileId, FileKey, MAX_RANGES, Manifest, PAGE_HASHES, Part, Range, TAG,
};

use crate::FilesError;
use crate::seal::open_chunk;

/// Pieces written between two flushes to disk.
pub const FLUSH_EVERY: u32 = 128;

const HAVE_VERSION: u8 = 1;
const NO_OWNER: [u8; 32] = [0; 32];
const TMP: &str = "tmp-";

/// A set of piece numbers below a fixed count.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Bits {
    n: u64,
    set: u64,
    bytes: Vec<u8>,
}

impl Bits {
    fn len_for(n: u64) -> usize {
        usize::try_from(n.div_ceil(8)).unwrap_or(usize::MAX)
    }

    fn new(n: u64) -> Bits {
        Bits {
            n,
            set: 0,
            bytes: vec![0; Self::len_for(n)],
        }
    }

    fn full(n: u64) -> Bits {
        let mut b = Bits::new(n);
        for i in 0..n {
            b.insert(i);
        }
        b
    }

    fn from_bytes(n: u64, bytes: &[u8]) -> Bits {
        let mut b = Bits::new(n);
        for i in 0..n {
            if bytes[(i / 8) as usize] >> (i % 8) & 1 == 1 {
                b.insert(i);
            }
        }
        b
    }

    fn has(&self, i: u64) -> bool {
        i < self.n && self.bytes[(i / 8) as usize] >> (i % 8) & 1 == 1
    }

    fn insert(&mut self, i: u64) {
        if i < self.n && !self.has(i) {
            self.bytes[(i / 8) as usize] |= 1 << (i % 8);
            self.set += 1;
        }
    }

    fn remove(&mut self, i: u64) {
        if self.has(i) {
            self.bytes[(i / 8) as usize] &= !(1 << (i % 8));
            self.set -= 1;
        }
    }

    fn all(&self) -> bool {
        self.set == self.n
    }

    /// Runs of numbers that aren't in the set, at most `max` of them.
    fn missing(&self, max: usize) -> Vec<Range> {
        let mut out: Vec<Range> = Vec::new();
        if self.all() {
            return out;
        }
        for i in (0..self.n).filter(|i| !self.has(*i)) {
            if let Some((s, n)) = out.last_mut()
                && *s + *n == i
            {
                *n += 1;
            } else if out.len() == max {
                break;
            } else {
                out.push((i, 1));
            }
        }
        out
    }
}

/// A file in the store.
#[derive(Clone, Debug)]
struct Held {
    manifest: Manifest,
    pages: Bits,
    chunks: Bits,
    owner: Option<Hash>,
    begun: u64,
    touched: u64,
    /// Pieces written since the last flush.
    dirty: u32,
    /// Pages read so far, checked.
    cache: BTreeMap<u64, Vec<u8>>,
    /// Every [`Reader`] of the file has a share of this.
    reading: Arc<()>,
}

impl Held {
    fn complete(&self) -> bool {
        self.pages.all() && self.chunks.all()
    }

    fn encode_have(&self) -> Vec<u8> {
        let mut b = vec![HAVE_VERSION];
        b.extend_from_slice(&self.owner.map_or(NO_OWNER, |h| h.0));
        b.extend_from_slice(&self.begun.to_be_bytes());
        b.extend_from_slice(&self.touched.to_be_bytes());
        b.extend_from_slice(&self.pages.bytes);
        b.extend_from_slice(&self.chunks.bytes);
        b
    }

    fn decode_have(manifest: Manifest, b: &[u8]) -> Option<Held> {
        let (np, nc) = (manifest.pages.len() as u64, manifest.chunk_count());
        let (lp, lc) = (Bits::len_for(np), Bits::len_for(nc));
        if b.len() != 49 + lp + lc || b[0] != HAVE_VERSION {
            return None;
        }
        let word = |at: usize| {
            let mut w = [0; 8];
            w.copy_from_slice(&b[at..at + 8]);
            u64::from_be_bytes(w)
        };
        let mut owner = [0; 32];
        owner.copy_from_slice(&b[1..33]);
        Some(Held {
            pages: Bits::from_bytes(np, &b[49..49 + lp]),
            chunks: Bits::from_bytes(nc, &b[49 + lp..]),
            owner: (owner != NO_OWNER).then_some(Hash(owner)),
            begun: word(33),
            touched: word(41),
            manifest,
            dirty: 0,
            cache: BTreeMap::new(),
            reading: Arc::default(),
        })
    }
}

/// What the store knows about a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Info {
    /// Its ID.
    pub id: FileId,
    /// Its size, before sealing.
    pub size: u64,
    /// Bytes set aside for it on disk (all of it, however much has come).
    pub stored: u64,
    /// Who uploaded it.
    pub owner: Option<Hash>,
    /// When it was begun (seconds).
    pub begun: u64,
    /// When a piece last came (seconds).
    pub touched: u64,
    /// Every piece is here.
    pub complete: bool,
    /// Pieces here, and pieces in all.
    pub progress: (u64, u64),
}

/// A folder of files in pieces.
#[derive(Debug)]
pub struct FileStore {
    dir: PathBuf,
    files: BTreeMap<FileId, Held>,
}

/// A file ID from 64 lowercase hex digits.
pub fn parse_id(s: &str) -> Option<FileId> {
    if s.len() != 64 || !s.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f')) {
        return None;
    }
    let mut out = [0; 32];
    for (i, b) in out.iter_mut().enumerate() {
        *b = u8::from_str_radix(s.get(i * 2..i * 2 + 2)?, 16).ok()?;
    }
    Some(Hash(out))
}

/// Bytes set aside for the files in `dir`, read without changing anything
/// (so it is safe while another program has the store open). Folders that
/// don't look like files count for nothing.
pub fn usage(dir: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    entries
        .flatten()
        .filter(|e| {
            e.file_name()
                .to_str()
                .is_some_and(|n| parse_id(n).is_some())
        })
        .filter_map(|e| std::fs::read(e.path().join("manifest")).ok())
        .filter_map(|b| Manifest::decode(&b).ok())
        .fold(0, |n, m| n.saturating_add(m.stored_bytes()))
}

fn seek_to(f: &mut File, at: u64) -> std::io::Result<()> {
    f.seek(SeekFrom::Start(at)).map(|_| ())
}

fn write_at(path: &Path, at: u64, bytes: &[u8]) -> Result<(), FilesError> {
    let go = || -> std::io::Result<()> {
        let mut f = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)?;
        seek_to(&mut f, at)?;
        f.write_all(bytes)
    };
    go().map_err(|e| FilesError::io("write", path, &e))
}

fn read_at(path: &Path, at: u64, len: usize) -> Result<Vec<u8>, FilesError> {
    let go = || -> std::io::Result<Vec<u8>> {
        let mut f = File::open(path)?;
        seek_to(&mut f, at)?;
        let mut b = vec![0; len];
        f.read_exact(&mut b)?;
        Ok(b)
    };
    go().map_err(|e| match e.kind() {
        // The file is shorter than it should be: the piece isn't there.
        std::io::ErrorKind::UnexpectedEof | std::io::ErrorKind::NotFound => FilesError::Damaged,
        _ => FilesError::io("read", path, &e),
    })
}

fn sync_file(path: &Path) -> Result<(), FilesError> {
    // Opened for writing: Windows can't flush a read-only handle.
    OpenOptions::new()
        .write(true)
        .open(path)
        .and_then(|f| f.sync_all())
        .map_err(|e| FilesError::io("flush", path, &e))
}

const SEALED: u64 = (CHUNK + TAG) as u64;
const PAGE: u64 = (PAGE_HASHES * 32) as u64;

fn read_page(dir: &Path, m: &Manifest, p: u64) -> Result<Vec<u8>, FilesError> {
    let want = usize::try_from(p)
        .ok()
        .and_then(|p| m.pages.get(p))
        .ok_or(FilesError::Damaged)?;
    let b = read_at(&dir.join("pages"), p * PAGE, m.page_len(p))?;
    if hash_blake3(&b) == *want {
        Ok(b)
    } else {
        Err(FilesError::Damaged)
    }
}

/// The hash of chunk `i`, from its page.
fn hash_in(page: &[u8], i: u64) -> Option<[u8; 32]> {
    let at = usize::try_from(i % PAGE_HASHES as u64).ok()? * 32;
    page.get(at..at + 32)?.try_into().ok()
}

fn read_chunk(dir: &Path, m: &Manifest, page: &[u8], i: u64) -> Result<Vec<u8>, FilesError> {
    let b = read_at(&dir.join("data"), i * SEALED, m.sealed_len(i))?;
    if Some(hash_blake3(&b).0) == hash_in(page, i) {
        Ok(b)
    } else {
        Err(FilesError::Damaged)
    }
}

impl FileStore {
    /// Opens the folder, creating it if needed. Folders of files that were
    /// being staged, and ones that can't be read, are removed.
    pub fn open(dir: &Path) -> Result<FileStore, FilesError> {
        create_dir_private(dir)?;
        let mut files = BTreeMap::new();
        let entries = std::fs::read_dir(dir).map_err(|e| FilesError::io("read", dir, &e))?;
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            let path = entry.path();
            if name.starts_with(TMP) {
                let _ = std::fs::remove_dir_all(&path);
                continue;
            }
            let Some(id) = parse_id(name) else { continue };
            match Self::load(&path, id)? {
                Some(h) => {
                    files.insert(id, h);
                }
                None => {
                    let _ = std::fs::remove_dir_all(&path);
                }
            }
        }
        Ok(FileStore {
            dir: dir.to_path_buf(),
            files,
        })
    }

    fn load(path: &Path, id: FileId) -> Result<Option<Held>, FilesError> {
        let Some(manifest) = read_optional(&path.join("manifest"))? else {
            return Ok(None);
        };
        let Ok(m) = Manifest::decode(&manifest) else {
            return Ok(None);
        };
        if m.id() != id {
            return Ok(None);
        }
        let have = read_optional(&path.join("have"))?;
        Ok(have.and_then(|b| Held::decode_have(m, &b)))
    }

    /// The folder.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn path(&self, id: &FileId) -> PathBuf {
        self.dir.join(id.to_hex())
    }

    fn held(&self, id: &FileId) -> Result<&Held, FilesError> {
        self.files.get(id).ok_or(FilesError::Unknown)
    }

    /// Makes room for a file (nothing happens if it is known already).
    /// `now` is in seconds.
    pub fn begin(
        &mut self,
        manifest: &Manifest,
        owner: Option<Hash>,
        now: u64,
    ) -> Result<FileId, FilesError> {
        let id = manifest.id();
        if self.files.contains_key(&id) {
            return Ok(id);
        }
        let held = Held {
            pages: Bits::new(manifest.pages.len() as u64),
            chunks: Bits::new(manifest.chunk_count()),
            manifest: manifest.clone(),
            owner,
            begun: now,
            touched: now,
            dirty: 0,
            cache: BTreeMap::new(),
            reading: Arc::default(),
        };
        let path = self.path(&id);
        create_dir_private(&path)?;
        write_atomic(&path.join("have"), &held.encode_have(), Privacy::OwnerOnly)?;
        write_atomic(
            &path.join("manifest"),
            &manifest.encode(),
            Privacy::OwnerOnly,
        )?;
        sync_dir(&self.dir)?;
        self.files.insert(id, held);
        Ok(id)
    }

    /// What is known about one file.
    pub fn info(&self, id: &FileId) -> Option<Info> {
        self.files.get(id).map(|h| Info {
            id: *id,
            size: h.manifest.size,
            stored: h.manifest.stored_bytes(),
            owner: h.owner,
            begun: h.begun,
            touched: h.touched,
            complete: h.complete(),
            progress: (h.pages.set + h.chunks.set, h.pages.n + h.chunks.n),
        })
    }

    /// Every file.
    pub fn list(&self) -> Vec<Info> {
        self.files.keys().filter_map(|id| self.info(id)).collect()
    }

    /// Bytes set aside for all files.
    pub fn used(&self) -> u64 {
        self.files
            .values()
            .fold(0, |n, h| n.saturating_add(h.manifest.stored_bytes()))
    }

    /// True if every piece of the file is here.
    pub fn complete(&self, id: &FileId) -> bool {
        self.files.get(id).is_some_and(Held::complete)
    }

    /// The file's manifest.
    pub fn manifest(&self, id: &FileId) -> Option<&Manifest> {
        self.files.get(id).map(|h| &h.manifest)
    }

    /// True if this piece is here.
    pub fn has(&self, id: &FileId, part: Part) -> bool {
        self.files.get(id).is_some_and(|h| match part {
            Part::Manifest => true,
            Part::Page(p) => h.pages.has(p),
            Part::Chunk(c) => h.chunks.has(c),
        })
    }

    /// Missing pages and chunks, as at most [`MAX_RANGES`] runs each.
    pub fn missing(&self, id: &FileId) -> Result<(Vec<Range>, Vec<Range>), FilesError> {
        let h = self.held(id)?;
        Ok((h.pages.missing(MAX_RANGES), h.chunks.missing(MAX_RANGES)))
    }

    /// Checks a piece against its hash and stores it. A chunk needs its
    /// page first ([`FilesError::Incomplete`] otherwise). When the last
    /// piece is in, everything is flushed to disk before this returns.
    pub fn put(
        &mut self,
        id: &FileId,
        part: Part,
        bytes: &[u8],
        now: u64,
    ) -> Result<(), FilesError> {
        let dir = self.path(id);
        if self.held(id)?.complete() || self.has(id, part) {
            return Ok(());
        }
        match part {
            Part::Manifest => return Ok(()),
            Part::Page(p) => {
                let h = self.files.get_mut(id).ok_or(FilesError::Unknown)?;
                let want = usize::try_from(p)
                    .ok()
                    .and_then(|p| h.manifest.pages.get(p));
                if want != Some(&hash_blake3(bytes)) || bytes.len() != h.manifest.page_len(p) {
                    return Err(FilesError::Damaged);
                }
                write_at(&dir.join("pages"), p * PAGE, bytes)?;
                h.pages.insert(p);
                h.cache.insert(p, bytes.to_vec());
            }
            Part::Chunk(i) => {
                let page = self.page(id, i / PAGE_HASHES as u64)?;
                let h = self.files.get_mut(id).ok_or(FilesError::Unknown)?;
                if i >= h.manifest.chunk_count()
                    || bytes.len() != h.manifest.sealed_len(i)
                    || hash_in(&page, i) != Some(hash_blake3(bytes).0)
                {
                    return Err(FilesError::Damaged);
                }
                write_at(&dir.join("data"), i * SEALED, bytes)?;
                h.chunks.insert(i);
            }
        }
        let h = self.files.get_mut(id).ok_or(FilesError::Unknown)?;
        h.touched = now;
        h.dirty += 1;
        if h.dirty >= FLUSH_EVERY || h.complete() {
            self.flush_one(id)?;
        }
        Ok(())
    }

    /// Notes that somebody still cares about an unfinished file.
    pub fn touch(&mut self, id: &FileId, now: u64) {
        if let Some(h) = self.files.get_mut(id) {
            h.touched = h.touched.max(now);
        }
    }

    /// Notes that a file here was opened, and writes that down with the
    /// next [`FileStore::flush`] (spike 11).
    pub fn mark_used(&mut self, id: &FileId, now: u64) {
        self.touch(id, now);
        if let Some(h) = self.files.get_mut(id) {
            h.dirty += 1;
        }
    }

    /// True while a [`Reader`] of the file exists: removing it now would
    /// cut that off halfway.
    pub fn being_read(&self, id: &FileId) -> bool {
        self.files
            .get(id)
            .is_some_and(|h| Arc::strong_count(&h.reading) > 1)
    }

    fn page(&mut self, id: &FileId, p: u64) -> Result<Vec<u8>, FilesError> {
        let dir = self.path(id);
        let h = self.files.get_mut(id).ok_or(FilesError::Unknown)?;
        if let Some(b) = h.cache.get(&p) {
            return Ok(b.clone());
        }
        if !h.pages.has(p) {
            return Err(FilesError::Incomplete);
        }
        match read_page(&dir, &h.manifest, p) {
            Ok(b) => {
                h.cache.insert(p, b.clone());
                Ok(b)
            }
            Err(FilesError::Damaged) => {
                h.pages.remove(p);
                h.dirty += 1;
                Err(FilesError::Damaged)
            }
            Err(e) => Err(e),
        }
    }

    /// Reads a piece and checks it. One that went bad on disk is dropped,
    /// so it counts as missing from then on.
    pub fn get(&mut self, id: &FileId, part: Part) -> Result<Vec<u8>, FilesError> {
        match part {
            Part::Manifest => Ok(self.held(id)?.manifest.encode()),
            Part::Page(p) => self.page(id, p),
            Part::Chunk(i) => {
                if !self.held(id)?.chunks.has(i) {
                    return Err(FilesError::Incomplete);
                }
                let page = self.page(id, i / PAGE_HASHES as u64)?;
                let dir = self.path(id);
                let h = self.files.get_mut(id).ok_or(FilesError::Unknown)?;
                let r = read_chunk(&dir, &h.manifest, &page, i);
                if r == Err(FilesError::Damaged) {
                    h.chunks.remove(i);
                    h.dirty += 1;
                }
                r
            }
        }
    }

    fn flush_one(&mut self, id: &FileId) -> Result<(), FilesError> {
        let dir = self.path(id);
        let Some(h) = self.files.get_mut(id) else {
            return Ok(());
        };
        for (name, any) in [("pages", h.pages.set), ("data", h.chunks.set)] {
            if any > 0 {
                sync_file(&dir.join(name))?;
            }
        }
        write_atomic(&dir.join("have"), &h.encode_have(), Privacy::OwnerOnly)?;
        h.dirty = 0;
        Ok(())
    }

    /// Writes down the progress of every unfinished file.
    pub fn flush(&mut self) -> Result<(), FilesError> {
        let dirty: Vec<FileId> = self
            .files
            .iter()
            .filter(|(_, h)| h.dirty > 0)
            .map(|(id, _)| *id)
            .collect();
        dirty.iter().try_for_each(|id| self.flush_one(id))
    }

    /// Deletes a file. The manifest goes first, so whatever a crash or a
    /// lock (Windows) leaves behind is swept away on the next open.
    pub fn remove(&mut self, id: &FileId) {
        if self.files.remove(id).is_some() {
            let path = self.path(id);
            let _ = std::fs::remove_file(path.join("manifest"));
            let _ = std::fs::remove_dir_all(&path);
        }
    }

    /// Moves a staged file in.
    pub fn adopt(
        &mut self,
        mut staged: Staged,
        owner: Option<Hash>,
        now: u64,
    ) -> Result<FileId, FilesError> {
        let id = staged.id;
        if self.files.contains_key(&id) {
            return Ok(id);
        }
        let m = &staged.manifest;
        let held = Held {
            pages: Bits::full(m.pages.len() as u64),
            chunks: Bits::full(m.chunk_count()),
            manifest: m.clone(),
            owner,
            begun: now,
            touched: now,
            dirty: 0,
            cache: BTreeMap::new(),
            reading: Arc::default(),
        };
        let have = staged.dir.join("have");
        write_atomic(&have, &held.encode_have(), Privacy::OwnerOnly)?;
        let to = self.path(&id);
        std::fs::rename(&staged.dir, &to).map_err(|e| FilesError::io("move", &staged.dir, &e))?;
        staged.dir = PathBuf::new();
        sync_dir(&self.dir)?;
        self.files.insert(id, held);
        Ok(id)
    }

    /// Opens a complete file for reading with its key.
    pub fn reader(&self, id: &FileId, key: &FileKey) -> Result<Reader, FilesError> {
        let h = self.held(id)?;
        if !h.complete() {
            return Err(FilesError::Incomplete);
        }
        Ok(Reader {
            dir: self.path(id),
            manifest: h.manifest.clone(),
            key: key.clone(),
            page: None,
            _reading: h.reading.clone(),
        })
    }
}

/// An encrypted file that isn't in the store yet. Dropping it deletes it.
#[derive(Debug)]
pub struct Staged {
    dir: PathBuf,
    id: FileId,
    manifest: Manifest,
}

impl Staged {
    /// Its ID.
    pub fn id(&self) -> FileId {
        self.id
    }

    /// Encrypts exactly `size` bytes from `source` into a new folder under
    /// `store_dir` (a [`FileStore`]'s), one chunk in memory at a time.
    pub fn seal(
        store_dir: &Path,
        source: &mut dyn Read,
        size: u64,
        key: &FileKey,
    ) -> Result<Staged, FilesError> {
        if size == 0 {
            return Err(FilesError::Empty);
        }
        let suffix = pooch_crypto::random_bytes::<12>().map_err(|_| FilesError::NoRandomness)?;
        let dir = store_dir.join(format!("{TMP}{}", pooch_crypto::to_hex(&suffix)));
        create_dir_private(&dir)?;
        // From here on, dropping `staged` cleans up.
        let mut staged = Staged {
            dir,
            id: Hash([0; 32]),
            manifest: Manifest {
                size,
                pages: Vec::new(),
            },
        };
        let hashes = staged.seal_chunks(source, size, key)?;
        let m = crate::seal::manifest_of(size, &hashes);
        write_atomic(&staged.dir.join("pages"), &hashes, Privacy::OwnerOnly)?;
        write_atomic(
            &staged.dir.join("manifest"),
            &m.encode(),
            Privacy::OwnerOnly,
        )?;
        staged.id = m.id();
        staged.manifest = m;
        Ok(staged)
    }

    fn seal_chunks(
        &self,
        source: &mut dyn Read,
        size: u64,
        key: &FileKey,
    ) -> Result<Vec<u8>, FilesError> {
        let path = self.dir.join("data");
        let data = File::create(&path).map_err(|e| FilesError::io("create", &path, &e))?;
        let mut data = std::io::BufWriter::with_capacity(1 << 20, data);
        let reading = |e: std::io::Error| match e.kind() {
            std::io::ErrorKind::UnexpectedEof => FilesError::Changed,
            _ => FilesError::Io {
                doing: "read the file".into(),
                error: e.to_string(),
            },
        };
        let mut hashes = Vec::new();
        let mut buf = vec![0; CHUNK];
        for i in 0..Manifest::chunks_for(size) {
            let left = size - i * CHUNK as u64;
            let n = usize::try_from(left).unwrap_or(CHUNK).min(CHUNK);
            source.read_exact(&mut buf[..n]).map_err(reading)?;
            let sealed = crate::seal::seal_chunk(key, i, size, &buf[..n])?;
            hashes.extend_from_slice(&hash_blake3(&sealed).0);
            data.write_all(&sealed)
                .map_err(|e| FilesError::io("write", &path, &e))?;
        }
        if source.read(&mut buf[..1]).map_err(reading)? != 0 {
            return Err(FilesError::Changed);
        }
        data.into_inner()
            .map_err(std::io::IntoInnerError::into_error)
            .and_then(|f| f.sync_all())
            .map_err(|e| FilesError::io("write", &path, &e))?;
        Ok(hashes)
    }
}

impl Drop for Staged {
    fn drop(&mut self) {
        if !self.dir.as_os_str().is_empty() {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }
}

/// Reads and decrypts a complete file, checking every chunk's hash and
/// seal. Independent of the store, so it can work on another thread.
#[derive(Debug)]
pub struct Reader {
    dir: PathBuf,
    manifest: Manifest,
    key: FileKey,
    page: Option<(u64, Vec<u8>)>,
    _reading: Arc<()>,
}

impl Reader {
    /// The file's size.
    pub fn size(&self) -> u64 {
        self.manifest.size
    }

    /// Number of chunks.
    pub fn chunks(&self) -> u64 {
        self.manifest.chunk_count()
    }

    /// Chunk `i`, decrypted.
    pub fn chunk(&mut self, i: u64) -> Result<Vec<u8>, FilesError> {
        let p = i / PAGE_HASHES as u64;
        if self.page.as_ref().is_none_or(|(n, _)| *n != p) {
            self.page = Some((p, read_page(&self.dir, &self.manifest, p)?));
        }
        let page = self.page.as_ref().map_or(&[][..], |(_, b)| b);
        let sealed = read_chunk(&self.dir, &self.manifest, page, i)?;
        open_chunk(&self.key, i, self.manifest.size, &sealed)
    }

    /// The whole file in memory, if it is at most `max` bytes.
    pub fn read_all(&mut self, max: u64) -> Result<Vec<u8>, FilesError> {
        if self.size() > max {
            return Err(FilesError::TooBig { max });
        }
        let mut out = Vec::new();
        for i in 0..self.chunks() {
            out.extend_from_slice(&self.chunk(i)?);
        }
        Ok(out)
    }

    /// At most `len` bytes from `offset`.
    pub fn read_range(&mut self, offset: u64, len: usize) -> Result<Vec<u8>, FilesError> {
        let end = offset.saturating_add(len as u64).min(self.size());
        let mut out = Vec::new();
        let mut at = offset;
        while at < end {
            let c = self.chunk(at / CHUNK as u64)?;
            let from = (at % CHUNK as u64) as usize;
            let take = usize::try_from(end - at)
                .unwrap_or(usize::MAX)
                .min(c.len().saturating_sub(from));
            if take == 0 {
                break;
            }
            out.extend_from_slice(&c[from..from + take]);
            at += take as u64;
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::seal::new_key;
    use proptest::prelude::*;

    fn data(n: usize) -> Vec<u8> {
        (0..n).map(|i| (i * 7 + i / 251) as u8).collect()
    }

    fn stage(s: &mut FileStore, plain: &[u8]) -> (FileId, FileKey) {
        let key = new_key().unwrap();
        let staged = Staged::seal(s.dir(), &mut &plain[..], plain.len() as u64, &key).unwrap();
        (s.adopt(staged, None, 1).unwrap(), key)
    }

    fn parts(m: &Manifest) -> Vec<Part> {
        let mut v: Vec<Part> = (0..m.pages.len() as u64).map(Part::Page).collect();
        v.extend((0..m.chunk_count()).map(Part::Chunk));
        v
    }

    #[test]
    fn a_staged_file_reads_back_exactly_and_survives_reopening() {
        let d = tempfile::tempdir().unwrap();
        for n in [1, CHUNK - 1, CHUNK, CHUNK + 1, CHUNK * 3 + 17] {
            let mut s = FileStore::open(d.path()).unwrap();
            let plain = data(n);
            let (id, key) = stage(&mut s, &plain);
            drop(s);
            let s = FileStore::open(d.path()).unwrap();
            assert!(s.complete(&id));
            let mut r = s.reader(&id, &key).unwrap();
            assert_eq!(r.read_all(u64::MAX).unwrap(), plain);
            assert_eq!(r.read_range(3, 40).unwrap(), plain[3.min(n)..43.min(n)]);
            assert!(matches!(
                r.read_all(n as u64 - 1),
                Err(FilesError::TooBig { .. })
            ));
        }
    }

    #[test]
    fn nothing_unencrypted_is_written() {
        let d = tempfile::tempdir().unwrap();
        let mut s = FileStore::open(d.path()).unwrap();
        let (id, _) = stage(&mut s, &b"find me on the disk ".repeat(100));
        for f in ["manifest", "pages", "data", "have"] {
            let b = std::fs::read(d.path().join(id.to_hex()).join(f)).unwrap();
            assert!(!b.windows(10).any(|w| w == b"find me on"), "{f}");
        }
    }

    #[test]
    fn wrong_pieces_are_refused_before_they_are_stored() {
        let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let mut from = FileStore::open(a.path()).unwrap();
        let (id, _) = stage(&mut from, &data(CHUNK * 3));
        let (other, _) = stage(&mut from, &data(CHUNK * 3));
        let m = from.manifest(&id).unwrap().clone();
        let mut to = FileStore::open(b.path()).unwrap();
        to.begin(&m, None, 1).unwrap();
        let mut put = |part, bytes: &[u8]| to.put(&id, part, bytes, 2);
        let c0 = from.get(&id, Part::Chunk(0)).unwrap();
        // A chunk before its page can't be checked.
        assert_eq!(put(Part::Chunk(0), &c0), Err(FilesError::Incomplete));
        let page = from.get(&id, Part::Page(0)).unwrap();
        let mut bad = page.clone();
        bad[0] ^= 1;
        assert_eq!(put(Part::Page(0), &bad), Err(FilesError::Damaged));
        assert_eq!(put(Part::Page(1), &page), Err(FilesError::Damaged));
        put(Part::Page(0), &page).unwrap();
        let mut bad = c0.clone();
        bad[9] ^= 1;
        // Tampered, at the wrong place, from another file, cut short.
        assert_eq!(put(Part::Chunk(0), &bad), Err(FilesError::Damaged));
        assert_eq!(put(Part::Chunk(1), &c0), Err(FilesError::Damaged));
        let o = from.get(&other, Part::Chunk(0)).unwrap();
        assert_eq!(put(Part::Chunk(0), &o), Err(FilesError::Damaged));
        assert_eq!(put(Part::Chunk(0), &c0[..99]), Err(FilesError::Damaged));
        assert_eq!(put(Part::Chunk(3), &c0), Err(FilesError::Damaged));
        put(Part::Chunk(0), &c0).unwrap();
        assert_eq!(to.missing(&id).unwrap(), (vec![], vec![(1, 2)]));
    }

    #[test]
    fn a_wrong_manifest_is_a_different_file() {
        let d = tempfile::tempdir().unwrap();
        let mut s = FileStore::open(d.path()).unwrap();
        let (id, key) = stage(&mut s, &data(CHUNK * 2));
        // Same chunks, but claiming one byte less.
        let mut m = s.manifest(&id).unwrap().clone();
        m.size -= 1;
        assert_ne!(m.id(), id);
        // Swapped in on disk, it is not the file any more.
        let path = d.path().join(id.to_hex()).join("manifest");
        drop(s);
        std::fs::write(&path, m.encode()).unwrap();
        let s = FileStore::open(d.path()).unwrap();
        assert!(s.reader(&id, &key).is_err() && s.info(&id).is_none());
    }

    #[test]
    fn a_piece_that_goes_bad_on_disk_is_missing_not_served() {
        let d = tempfile::tempdir().unwrap();
        let mut s = FileStore::open(d.path()).unwrap();
        let (id, key) = stage(&mut s, &data(CHUNK * 2));
        let path = d.path().join(id.to_hex()).join("data");
        let mut b = std::fs::read(&path).unwrap();
        b[CHUNK + TAG + 5] ^= 1;
        std::fs::write(&path, b).unwrap();
        assert_eq!(
            s.reader(&id, &key).unwrap().read_all(u64::MAX),
            Err(FilesError::Damaged)
        );
        assert!(s.get(&id, Part::Chunk(0)).is_ok());
        assert_eq!(s.get(&id, Part::Chunk(1)), Err(FilesError::Damaged));
        assert!(!s.complete(&id));
        assert_eq!(s.missing(&id).unwrap().1, [(1, 1)]);
    }

    #[test]
    fn a_file_that_changes_while_it_is_read_is_an_error() {
        let d = tempfile::tempdir().unwrap();
        let s = FileStore::open(d.path()).unwrap();
        let key = new_key().unwrap();
        for claimed in [99, 101] {
            let r = Staged::seal(s.dir(), &mut &[1u8; 100][..], claimed, &key);
            assert_eq!(r.err(), Some(FilesError::Changed), "{claimed}");
        }
        let empty = Staged::seal(s.dir(), &mut &[][..], 0, &key);
        assert_eq!(empty.err(), Some(FilesError::Empty));
        // Nothing is left behind.
        assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 0);
    }

    #[test]
    fn removing_a_file_frees_its_space_and_leftovers_are_swept() {
        let d = tempfile::tempdir().unwrap();
        let mut s = FileStore::open(d.path()).unwrap();
        let (id, _) = stage(&mut s, &data(1000));
        assert!(s.used() > 1000);
        assert_eq!(usage(d.path()), s.used());
        s.remove(&id);
        assert_eq!((s.used(), s.list().len()), (0, 0));
        assert_eq!(usage(d.path()), 0);
        std::fs::create_dir(d.path().join("tmp-abc")).unwrap();
        std::fs::create_dir(d.path().join(id.to_hex())).unwrap();
        std::fs::write(d.path().join("notes.txt"), "mine").unwrap();
        FileStore::open(d.path()).unwrap();
        // Only what isn't ours stays.
        let left: Vec<_> = std::fs::read_dir(d.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(left, ["notes.txt"]);
    }

    proptest! {
        #![proptest_config(ProptestConfig {
            // It writes real files, so fewer unless `PROPTEST_CASES` says.
            cases: std::env::var("PROPTEST_CASES")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(32),
            ..ProptestConfig::default()
        })]
        /// Pieces in any order, with the process dying at any point: what
        /// the reopened store says it has is right, and it can finish.
        #[test]
        fn a_crash_at_any_piece_never_corrupts(
            size in 1usize..CHUNK * 5,
            order in any::<u64>(),
            crash in 0usize..8,
            flush in any::<bool>(),
        ) {
            let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
            let mut from = FileStore::open(a.path()).unwrap();
            let plain = data(size);
            let (id, key) = stage(&mut from, &plain);
            let m = from.manifest(&id).unwrap().clone();
            let mut to = FileStore::open(b.path()).unwrap();
            to.begin(&m, None, 1).unwrap();
            let mut todo = parts(&m);
            let n = todo.len();
            todo[1..].rotate_left((order as usize) % (n - 1).max(1));
            for p in todo.iter().take(crash) {
                to.put(&id, *p, &from.get(&id, *p).unwrap(), 2).unwrap();
            }
            if flush {
                to.flush().unwrap();
            }
            drop(to);
            let mut to = FileStore::open(b.path()).unwrap();
            if flush {
                prop_assert_eq!(to.info(&id).unwrap().progress.0, crash.min(n) as u64);
            }
            for p in parts(&m) {
                if to.has(&id, p) {
                    prop_assert_eq!(to.get(&id, p).unwrap(), from.get(&id, p).unwrap());
                } else {
                    to.put(&id, p, &from.get(&id, p).unwrap(), 3).unwrap();
                }
            }
            prop_assert!(to.complete(&id));
            prop_assert_eq!(to.reader(&id, &key).unwrap().read_all(u64::MAX).unwrap(), plain);
        }
    }
}
