//! Files (spike 9): what a message says about its files, what the server
//! may read about them, the manifest that names a file's pieces, and the
//! messages that carry the pieces. The design is in
//! `docs/poc/spike-9.md`.
//!
//! ```text
//! file     --cut-->  chunks of CHUNK bytes, each sealed
//! chunks   --BLAKE3-->  chunk hashes, PAGE_HASHES to a page
//! pages    --BLAKE3-->  page hashes, listed in the manifest with the size
//! manifest --BLAKE3-->  the file's ID
//! ```
//!
//! Every manifest, page and sealed chunk fits in one 30 KiB frame, so a
//! receiver checks each one against a hash it already trusts before it
//! keeps it.
//!
//! - [`Attachment`] is in the **encrypted** message body: the file's key,
//!   name, type and so on.
//! - [`FileRefs`] sits in the clear next to the ciphertext
//!   ([`crate::envelope::Sealed::refs`]), signed by the author: which
//!   stored files a message uses, or which message a deletion deletes. It
//!   is what lets a server without the key look after the files.
//! - [`FileMsg`] travels on the connection's file channel.

use core::fmt;

use crate::codec::{Dec, Enc, decode_canonical};
use crate::{EntryId, Hash, WireError};

/// Plaintext bytes in a chunk (every one but a file's last).
pub const CHUNK: usize = 28 * 1024;
/// Bytes sealing adds to a chunk (the AEAD tag).
pub const TAG: usize = 16;
/// Chunk hashes in a page (every one but a file's last).
pub const PAGE_HASHES: usize = 896;
/// Most pages in a manifest: the largest file is `CHUNK * PAGE_HASHES *
/// MAX_PAGES` bytes, about 21 GiB, whatever a host allows.
pub const MAX_PAGES: usize = 896;
/// Most files in one message.
pub const MAX_FILES: usize = 10;
/// Largest preview, in bytes.
pub const MAX_THUMB: u64 = 256 * 1024;
/// Longest file name, in bytes of UTF-8.
pub const MAX_NAME: usize = 480;
/// Longest description, in bytes of UTF-8.
pub const MAX_ALT: usize = 1000;
/// Longest type string.
pub const MAX_KIND: usize = 100;
/// Most missing ranges in one [`FileMsg::State`]; the sender asks again
/// for the rest.
pub const MAX_RANGES: usize = 512;

const MANIFEST_VERSION: u64 = 1;

/// A file's ID: BLAKE3 of its encoded [`Manifest`].
pub type FileId = Hash;

fn shape(what: &str) -> WireError {
    WireError::Shape(what.into())
}

/// A file's secret key. `Debug` never prints it.
#[derive(Clone, PartialEq, Eq)]
pub struct FileKey(pub [u8; 32]);

impl fmt::Debug for FileKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("FileKey(..)")
    }
}

impl FileKey {
    fn read(d: &mut Dec<'_>) -> Result<FileKey, WireError> {
        <[u8; 32]>::try_from(d.bytes()?)
            .map(FileKey)
            .map_err(|_| shape("a file key must be 32 bytes"))
    }
}

/// A picture's preview: a small file of its own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Thumb {
    /// Its key.
    pub key: FileKey,
    /// Its ID.
    pub id: FileId,
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
}

/// One file of a message, as its author describes it. Everything here is
/// the author's claim: readers check the content before they show it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attachment {
    /// The file's name (untrusted: clean it before using it).
    pub name: String,
    /// The type the author's app found in the content (`image/jpeg`).
    pub kind: String,
    /// Size in bytes.
    pub size: u64,
    /// The key its chunks are sealed with.
    pub key: FileKey,
    /// The file's ID.
    pub id: FileId,
    /// A picture's width and height.
    pub dims: Option<(u32, u32)>,
    /// The author's description, for people who can't see the picture.
    pub alt: Option<String>,
    /// A picture's preview.
    pub thumb: Option<Thumb>,
}

impl Attachment {
    pub(crate) fn write(&self, e: &mut Enc) {
        e.array(8)
            .str(&self.name)
            .str(&self.kind)
            .u64(self.size)
            .bytes(&self.key.0)
            .hash(&self.id);
        e.opt(&self.dims, |e, (w, h)| {
            e.array(2).u64(u64::from(*w)).u64(u64::from(*h));
        });
        e.opt(&self.alt, |e, a| {
            e.str(a);
        });
        e.opt(&self.thumb, |e, t| {
            e.array(4)
                .bytes(&t.key.0)
                .hash(&t.id)
                .u64(u64::from(t.width))
                .u64(u64::from(t.height));
        });
    }

    pub(crate) fn read(d: &mut Dec<'_>) -> Result<Attachment, WireError> {
        d.array_of(8)?;
        let name = d.str()?;
        let kind = d.str()?;
        let size = d.u64()?;
        let key = FileKey::read(d)?;
        let id = d.hash()?;
        let dims = d.opt(|d| {
            d.array_of(2)?;
            Ok((d.u32()?, d.u32()?))
        })?;
        let alt = d.opt(|d| d.str())?;
        let thumb = d.opt(|d| {
            d.array_of(4)?;
            Ok(Thumb {
                key: FileKey::read(d)?,
                id: d.hash()?,
                width: d.u32()?,
                height: d.u32()?,
            })
        })?;
        if name.is_empty() || name.len() > MAX_NAME {
            return Err(shape("file name length"));
        }
        if kind.is_empty() || kind.len() > MAX_KIND {
            return Err(shape("file type length"));
        }
        if size == 0 {
            return Err(shape("empty file"));
        }
        if alt
            .as_ref()
            .is_some_and(|a| a.is_empty() || a.len() > MAX_ALT)
        {
            return Err(shape("file description length"));
        }
        if dims.is_some_and(|(w, h)| w == 0 || h == 0)
            || thumb
                .as_ref()
                .is_some_and(|t| t.width == 0 || t.height == 0)
        {
            return Err(shape("picture without a size"));
        }
        Ok(Attachment {
            name,
            kind,
            size,
            key,
            id,
            dims,
            alt,
            thumb,
        })
    }

    /// The readable reference for this file.
    pub fn file_ref(&self) -> FileRef {
        FileRef {
            file: self.id,
            thumb: self.thumb.as_ref().map(|t| t.id),
        }
    }
}

/// The IDs of one attached file and its preview.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileRef {
    /// The file.
    pub file: FileId,
    /// Its preview.
    pub thumb: Option<FileId>,
}

/// What a sealed entry says about files in the clear.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FileRefs {
    /// A message that uses these files (1 to [`MAX_FILES`]).
    Uses {
        /// The files, in the message's order.
        files: Vec<FileRef>,
        /// On a re-post: the message's first entry.
        first: Option<EntryId>,
    },
    /// A deletion of a message that uses files: the message (its first
    /// entry).
    Deletes(EntryId),
}

impl FileRefs {
    pub(crate) fn write(&self, e: &mut Enc) {
        match self {
            FileRefs::Uses { files, first } => {
                e.array(3).u64(0);
                e.list(files, |e, f| {
                    e.array(2).hash(&f.file);
                    e.opt(&f.thumb, |e, t| {
                        e.hash(t);
                    });
                });
                e.opt(first, |e, x| {
                    e.hash(x);
                });
            }
            FileRefs::Deletes(m) => {
                e.array(2).u64(1).hash(m);
            }
        }
    }

    pub(crate) fn read(d: &mut Dec<'_>) -> Result<FileRefs, WireError> {
        match (d.array_any()?, d.u64()?) {
            (3, 0) => {
                let files = d.list(|d| {
                    d.array_of(2)?;
                    Ok(FileRef {
                        file: d.hash()?,
                        thumb: d.opt(|d| d.hash())?,
                    })
                })?;
                if files.is_empty() || files.len() > MAX_FILES {
                    return Err(shape("number of files"));
                }
                Ok(FileRefs::Uses {
                    files,
                    first: d.opt(|d| d.hash())?,
                })
            }
            (2, 1) => Ok(FileRefs::Deletes(d.hash()?)),
            _ => Err(shape("file references")),
        }
    }
}

/// Names every piece of a file. Hash it to get the file's ID.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Manifest {
    /// Size of the file in bytes (before sealing).
    pub size: u64,
    /// BLAKE3 of each page (a page is its chunks' hashes, concatenated).
    pub pages: Vec<Hash>,
}

impl Manifest {
    /// Chunks in a file of `size` bytes.
    pub fn chunks_for(size: u64) -> u64 {
        size.div_ceil(CHUNK as u64)
    }

    /// Pages in a file of `size` bytes.
    pub fn pages_for(size: u64) -> u64 {
        Self::chunks_for(size).div_ceil(PAGE_HASHES as u64)
    }

    /// Number of chunks.
    pub fn chunk_count(&self) -> u64 {
        Self::chunks_for(self.size)
    }

    /// Plaintext bytes in chunk `i`.
    pub fn plain_len(&self, i: u64) -> usize {
        let start = i.saturating_mul(CHUNK as u64);
        usize::try_from(self.size.saturating_sub(start).min(CHUNK as u64)).unwrap_or(CHUNK)
    }

    /// Sealed bytes in chunk `i`.
    pub fn sealed_len(&self, i: u64) -> usize {
        self.plain_len(i) + TAG
    }

    /// Bytes in page `p`.
    pub fn page_len(&self, p: u64) -> usize {
        let start = p.saturating_mul(PAGE_HASHES as u64);
        let n = self
            .chunk_count()
            .saturating_sub(start)
            .min(PAGE_HASHES as u64);
        usize::try_from(n).unwrap_or(PAGE_HASHES) * 32
    }

    /// Bytes the file takes in storage: sealed chunks, pages, manifest.
    pub fn stored_bytes(&self) -> u64 {
        self.size
            .saturating_add(self.chunk_count().saturating_mul(TAG as u64 + 32))
            .saturating_add(self.encode().len() as u64)
    }

    /// Canonical encoding.
    pub fn encode(&self) -> Vec<u8> {
        let mut e = Enc::new();
        e.array(3).u64(MANIFEST_VERSION).u64(self.size);
        e.list(&self.pages, |e, p| {
            e.hash(p);
        });
        e.into_bytes()
    }

    /// Strict decode: the number of pages must be what the size implies.
    pub fn decode(bytes: &[u8]) -> Result<Manifest, WireError> {
        decode_canonical(
            bytes,
            |d| {
                d.array_of(3)?;
                let v = d.u64()?;
                if v != MANIFEST_VERSION {
                    return Err(WireError::Shape(format!("manifest version {v}")));
                }
                let size = d.u64()?;
                let want = Manifest::pages_for(size);
                if size == 0 || want > MAX_PAGES as u64 {
                    return Err(shape("manifest size"));
                }
                let pages = d.list(|d| d.hash())?;
                if pages.len() as u64 != want {
                    return Err(shape("manifest pages"));
                }
                Ok(Manifest { size, pages })
            },
            Manifest::encode,
        )
    }

    /// The file's ID.
    pub fn id(&self) -> FileId {
        pooch_crypto::hash_blake3(&self.encode())
    }
}

/// The associated data of a sealed chunk: its position, the number of
/// chunks and the file's size. (The key is the file's own, so chunks can't
/// move between files either.)
pub fn chunk_aad(index: u64, count: u64, size: u64) -> Vec<u8> {
    let mut e = Enc::new();
    e.array(4)
        .str("pooch file chunk v1")
        .u64(index)
        .u64(count)
        .u64(size);
    e.into_bytes()
}

/// One piece of a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Part {
    /// The manifest.
    Manifest,
    /// Page `n`.
    Page(u64),
    /// Sealed chunk `n`.
    Chunk(u64),
}

impl Part {
    fn write(self, e: &mut Enc) {
        let (k, n) = match self {
            Part::Manifest => (0, 0),
            Part::Page(n) => (1, n),
            Part::Chunk(n) => (2, n),
        };
        e.array(2).u64(k).u64(n);
    }

    fn read(d: &mut Dec<'_>) -> Result<Part, WireError> {
        d.array_of(2)?;
        match (d.u64()?, d.u64()?) {
            (0, 0) => Ok(Part::Manifest),
            (1, n) => Ok(Part::Page(n)),
            (2, n) => Ok(Part::Chunk(n)),
            _ => Err(shape("file part")),
        }
    }
}

/// A run of piece numbers: first, how many.
pub type Range = (u64, u64);

fn write_ranges(e: &mut Enc, r: &[Range]) {
    e.list(r, |e, (start, len)| {
        e.array(2).u64(*start).u64(*len);
    });
}

fn read_ranges(d: &mut Dec<'_>) -> Result<Vec<Range>, WireError> {
    let v = d.list(|d| {
        d.array_of(2)?;
        Ok((d.u64()?, d.u64()?))
    })?;
    let ends_ok = v.iter().all(|(s, n)| *n > 0 && s.checked_add(*n).is_some());
    // Ascending, and with a gap between runs (or they'd be one run).
    let sorted = v.windows(2).all(|w| w[0].0.saturating_add(w[0].1) < w[1].0);
    if !ends_ok || !sorted || v.len() > MAX_RANGES {
        return Err(shape("missing ranges"));
    }
    Ok(v)
}

/// A message on the file channel. All of them are safe to lose, repeat or
/// reorder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FileMsg {
    /// Member → server: I want to upload this file (also "how far did we
    /// get?").
    Begin {
        /// The file.
        id: FileId,
        /// Its encoded [`Manifest`].
        manifest: Vec<u8>,
    },
    /// Server → member: what is still missing of an upload. Nothing: the
    /// server has all of it, safely on disk.
    State {
        /// The file.
        id: FileId,
        /// Missing pages.
        pages: Vec<Range>,
        /// Missing chunks (at most [`MAX_RANGES`] runs).
        chunks: Vec<Range>,
    },
    /// Member → server: a piece of an upload.
    Put {
        /// The file.
        id: FileId,
        /// Which piece.
        part: Part,
        /// Its bytes.
        bytes: Vec<u8>,
    },
    /// Server → member: checked and stored.
    Got {
        /// The file.
        id: FileId,
        /// Which piece.
        part: Part,
    },
    /// Member → server: send me a piece.
    Get {
        /// The file.
        id: FileId,
        /// Which piece.
        part: Part,
    },
    /// Server → member: the piece.
    Data {
        /// The file.
        id: FileId,
        /// Which piece.
        part: Part,
        /// Its bytes.
        bytes: Vec<u8>,
    },
    /// Server → member: no.
    Refused {
        /// The file.
        id: FileId,
        /// A stable code.
        code: String,
        /// What to tell the person.
        message: String,
    },
    /// Member → server: I cancelled this upload; forget it.
    Drop {
        /// The file.
        id: FileId,
    },
    /// Server → member, after sign-in: the largest file it takes.
    Limits {
        /// Bytes.
        max_file: u64,
    },
}

impl FileMsg {
    /// Canonical bytes (without the channel byte).
    pub fn encode(&self) -> Vec<u8> {
        let mut e = Enc::new();
        match self {
            FileMsg::Begin { id, manifest } => {
                e.array(3).u64(0).hash(id).bytes(manifest);
            }
            FileMsg::State { id, pages, chunks } => {
                e.array(4).u64(1).hash(id);
                write_ranges(&mut e, pages);
                write_ranges(&mut e, chunks);
            }
            FileMsg::Put { id, part, bytes } => {
                e.array(4).u64(2).hash(id);
                part.write(&mut e);
                e.bytes(bytes);
            }
            FileMsg::Got { id, part } => {
                e.array(3).u64(3).hash(id);
                part.write(&mut e);
            }
            FileMsg::Get { id, part } => {
                e.array(3).u64(4).hash(id);
                part.write(&mut e);
            }
            FileMsg::Data { id, part, bytes } => {
                e.array(4).u64(5).hash(id);
                part.write(&mut e);
                e.bytes(bytes);
            }
            FileMsg::Refused { id, code, message } => {
                e.array(4).u64(6).hash(id).str(code).str(message);
            }
            FileMsg::Drop { id } => {
                e.array(2).u64(7).hash(id);
            }
            FileMsg::Limits { max_file } => {
                e.array(2).u64(8).u64(*max_file);
            }
        }
        e.into_bytes()
    }

    /// Strict decode.
    pub fn decode(bytes: &[u8]) -> Result<FileMsg, WireError> {
        decode_canonical(
            bytes,
            |d| {
                let n = d.array_any()?;
                let tag = d.u64()?;
                let want = match tag {
                    1 | 2 | 5 | 6 => 4,
                    0 | 3 | 4 => 3,
                    7 | 8 => 2,
                    _ => return Err(WireError::Shape(format!("unknown file message {tag}"))),
                };
                if n != want {
                    return Err(shape("file message length"));
                }
                if tag == 8 {
                    return Ok(FileMsg::Limits { max_file: d.u64()? });
                }
                let id = d.hash()?;
                Ok(match tag {
                    0 => FileMsg::Begin {
                        id,
                        manifest: d.bytes()?.to_vec(),
                    },
                    1 => FileMsg::State {
                        id,
                        pages: read_ranges(d)?,
                        chunks: read_ranges(d)?,
                    },
                    2 => FileMsg::Put {
                        id,
                        part: Part::read(d)?,
                        bytes: d.bytes()?.to_vec(),
                    },
                    3 => FileMsg::Got {
                        id,
                        part: Part::read(d)?,
                    },
                    4 => FileMsg::Get {
                        id,
                        part: Part::read(d)?,
                    },
                    5 => FileMsg::Data {
                        id,
                        part: Part::read(d)?,
                        bytes: d.bytes()?.to_vec(),
                    },
                    6 => FileMsg::Refused {
                        id,
                        code: d.str()?,
                        message: d.str()?,
                    },
                    _ => FileMsg::Drop { id },
                })
            },
            FileMsg::encode,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h(b: u8) -> Hash {
        Hash([b; 32])
    }

    #[test]
    fn manifest_sizes_follow_the_file_size() {
        let c = CHUNK as u64;
        for (size, chunks, pages) in [
            (1, 1, 1),
            (c, 1, 1),
            (c + 1, 2, 1),
            (c * 896, 896, 1),
            (c * 896 + 1, 897, 2),
        ] {
            assert_eq!(Manifest::chunks_for(size), chunks, "{size}");
            assert_eq!(Manifest::pages_for(size), pages, "{size}");
        }
        let m = Manifest {
            size: c * 896 + 5,
            pages: vec![h(1), h(2)],
        };
        assert_eq!(m.sealed_len(0), CHUNK + TAG);
        assert_eq!(m.sealed_len(896), 5 + TAG);
        assert_eq!(m.page_len(0), 896 * 32);
        assert_eq!(m.page_len(1), 32);
        assert_eq!(Manifest::decode(&m.encode()).unwrap(), m);
    }

    #[test]
    fn a_manifest_with_the_wrong_shape_is_refused() {
        for m in [
            Manifest {
                size: 0,
                pages: Vec::new(),
            },
            Manifest {
                size: 10,
                pages: Vec::new(),
            },
            Manifest {
                size: 10,
                pages: vec![h(1), h(2)],
            },
            Manifest {
                size: u64::MAX,
                pages: vec![h(1)],
            },
        ] {
            assert!(Manifest::decode(&m.encode()).is_err(), "{m:?}");
        }
    }

    #[test]
    fn the_largest_pieces_fit_a_frame() {
        let limit = 30 * 1024 - 1; // one byte names the channel
        let m = Manifest {
            size: (CHUNK * PAGE_HASHES * MAX_PAGES) as u64,
            pages: vec![h(1); MAX_PAGES],
        };
        assert_eq!(Manifest::decode(&m.encode()).unwrap(), m);
        for (part, len) in [
            (Part::Manifest, m.encode().len()),
            (Part::Page(u64::MAX), PAGE_HASHES * 32),
            (Part::Chunk(u64::MAX), CHUNK + TAG),
        ] {
            let msg = FileMsg::Data {
                id: h(1),
                part,
                bytes: vec![0; len],
            };
            assert!(msg.encode().len() <= limit, "{part:?}");
        }
        let state = FileMsg::State {
            id: h(1),
            pages: Vec::new(),
            chunks: (0..MAX_RANGES as u64)
                .map(|i| (u64::MAX / 2 + i * 3, 1 << 33))
                .collect(),
        };
        assert!(state.encode().len() <= limit);
    }

    #[test]
    fn ranges_must_be_ascending_and_apart() {
        for bad in [
            vec![(0, 0)],
            vec![(5, 1), (0, 1)],
            vec![(0, 2), (1, 2)],
            vec![(0, 2), (2, 2)],
            vec![(u64::MAX, 2)],
        ] {
            let m = FileMsg::State {
                id: h(1),
                pages: Vec::new(),
                chunks: bad.clone(),
            };
            assert!(FileMsg::decode(&m.encode()).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn keys_never_show_in_debug_output() {
        assert_eq!(format!("{:?}", FileKey([7; 32])), "FileKey(..)");
    }
}
