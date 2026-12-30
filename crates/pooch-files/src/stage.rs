//! From a file on this device to encrypted pieces and the
//! [`Attachment`] that describes them in the message.
//!
//! [`inspect`] looks at a file when it is attached, so the person can be
//! told what they are about to send; [`prepare`] encrypts it when they
//! send it.

use std::fs::File;
use std::io::{Read, Seek};
use std::path::Path;

use pooch_wire::file::{Attachment, MAX_ALT, Thumb};

use crate::clean::{clean, orientation};
use crate::name::safe_name;
use crate::picture::{Preview, preview};
use crate::seal::new_key;
use crate::sniff::{FileKind, HEAD, sniff};
use crate::store::Staged;
use crate::{FilesError, size_words};

/// Largest picture Pooch cleans, previews or shows: those steps need it
/// whole in memory. A larger one is sent and shown as a plain file.
pub const MAX_PICTURE: u64 = 32 * 1024 * 1024;

/// What to tell someone before they send a file Pooch can't clean.
pub const MAY_INCLUDE_DETAILS: &str = "This file may include details such as where it was taken.";

/// What a file is, before it is sent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Inspection {
    /// Its name, made safe.
    pub name: String,
    /// Its type, from its content.
    pub kind: FileKind,
    /// Its size in bytes.
    pub size: u64,
    /// The preview, for a picture Pooch can show.
    pub preview: Option<Preview>,
    /// Pooch can remove hidden details from it (and will, unless asked to
    /// keep the original).
    pub cleanable: bool,
    /// It may hold hidden details Pooch can't remove
    /// ([`MAY_INCLUDE_DETAILS`]).
    pub may_hide_details: bool,
}

/// Choices for one file.
#[derive(Clone, Debug, Default)]
pub struct Options {
    /// Send the exact bytes, hidden details and all.
    pub keep_original: bool,
    /// A description of the picture.
    pub alt: Option<String>,
}

/// An encrypted file (and its preview), ready for the store.
#[derive(Debug)]
pub struct Prepared {
    /// What goes in the message.
    pub attachment: Attachment,
    /// The file, then its preview if it has one.
    pub files: Vec<Staged>,
}

struct Source {
    file: File,
    size: u64,
    kind: FileKind,
}

fn open(path: &Path) -> Result<Source, FilesError> {
    let io = |e: std::io::Error| FilesError::io("read", path, &e);
    let mut file = File::open(path).map_err(io)?;
    let meta = file.metadata().map_err(io)?;
    if !meta.is_file() {
        return Err(FilesError::Io {
            doing: format!("send {}", path.display()),
            error: "it isn't a file".into(),
        });
    }
    let size = meta.len();
    if size == 0 {
        return Err(FilesError::Empty);
    }
    let mut head = Vec::new();
    (&mut file)
        .take(HEAD as u64)
        .read_to_end(&mut head)
        .map_err(io)?;
    file.rewind().map_err(io)?;
    Ok(Source {
        file,
        size,
        kind: sniff(&head),
    })
}

/// The whole picture, if it is one Pooch can handle in memory.
fn picture_bytes(path: &Path, s: &mut Source) -> Result<Option<Vec<u8>>, FilesError> {
    if !s.kind.is_picture() || s.size > MAX_PICTURE {
        return Ok(None);
    }
    let io = |e: std::io::Error| FilesError::io("read", path, &e);
    let mut b = Vec::new();
    (&mut s.file)
        .take(MAX_PICTURE + 1)
        .read_to_end(&mut b)
        .map_err(io)?;
    s.file.rewind().map_err(io)?;
    if b.len() as u64 != s.size {
        return Err(FilesError::Changed);
    }
    Ok(Some(b))
}

/// Looks at the file at `path`, called `name` by whoever attached it.
pub fn inspect(path: &Path, name: &str) -> Result<Inspection, FilesError> {
    let mut s = open(path)?;
    let bytes = picture_bytes(path, &mut s)?;
    let cleaned = bytes.as_ref().and_then(|b| clean(s.kind, b).ok());
    Ok(Inspection {
        name: safe_name(name),
        kind: s.kind,
        size: s.size,
        preview: bytes
            .as_ref()
            .and_then(|b| preview(s.kind, b, orientation(s.kind, b))),
        cleanable: cleaned.is_some(),
        may_hide_details: cleaned.is_none() && (s.kind.is_picture() || s.kind.may_hide_details()),
    })
}

/// Cleans (unless told not to) and encrypts the file at `path` into new
/// folders under `store_dir`. `max` is the community's size limit.
pub fn prepare(
    store_dir: &Path,
    path: &Path,
    name: &str,
    max: u64,
    options: &Options,
) -> Result<Prepared, FilesError> {
    let mut s = open(path)?;
    let bytes = picture_bytes(path, &mut s)?;
    let turned = bytes
        .as_ref()
        .map(|b| (preview(s.kind, b, orientation(s.kind, b)), b));
    let small = turned.and_then(|(p, _)| p);
    let cleaned = match &bytes {
        Some(b) if !options.keep_original => clean(s.kind, b).ok().map(|c| c.bytes),
        _ => None,
    };
    let key = new_key()?;
    let size = cleaned.as_ref().map_or(s.size, |b| b.len() as u64);
    if size > max {
        return Err(FilesError::TooBig { max });
    }
    let file = match &cleaned {
        Some(b) => Staged::seal(store_dir, &mut &b[..], size, &key)?,
        None => Staged::seal(store_dir, &mut s.file, size, &key)?,
    };
    let id = file.id();
    let mut files = vec![file];
    let mut thumb = None;
    if let Some(p) = &small {
        let key = new_key()?;
        let t = Staged::seal(store_dir, &mut &p.bytes[..], p.bytes.len() as u64, &key)?;
        thumb = Some(Thumb {
            key,
            id: t.id(),
            width: p.width,
            height: p.height,
        });
        files.push(t);
    }
    let alt = options
        .alt
        .as_deref()
        .map(|a| clip(a.trim(), MAX_ALT))
        .filter(|a| !a.is_empty())
        .map(str::to_string);
    Ok(Prepared {
        attachment: Attachment {
            name: safe_name(name),
            kind: s.kind.mime().into(),
            size,
            key,
            id,
            dims: small.map(|p| p.full),
            alt,
            thumb,
        },
        files,
    })
}

/// The longest start of `s` within `max` bytes, on a character boundary.
fn clip(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut n = max;
    while !s.is_char_boundary(n) {
        n -= 1;
    }
    &s[..n]
}

/// One line about a file: `park.jpg (Picture, 1.4 MB)`.
pub fn describe(name: &str, kind: FileKind, size: u64) -> String {
    format!("{name} ({}, {})", kind.words(), size_words(size))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clean::tests::{SECRET, dirty_jpeg};
    use crate::picture::tests::png_claiming;
    use crate::store::FileStore;
    use pooch_wire::file::FileKey;

    struct Desk {
        dir: tempfile::TempDir,
        store: FileStore,
    }

    impl Desk {
        fn new() -> Desk {
            let dir = tempfile::tempdir().unwrap();
            let store = FileStore::open(&dir.path().join("files")).unwrap();
            Desk { dir, store }
        }

        fn write(&self, name: &str, b: &[u8]) -> std::path::PathBuf {
            let p = self.dir.path().join(name);
            std::fs::write(&p, b).unwrap();
            p
        }

        fn send(&mut self, p: &Path, max: u64, o: &Options) -> Result<Attachment, FilesError> {
            let name = p.file_name().unwrap().to_str().unwrap().to_string();
            let ready = prepare(self.store.dir(), p, &name, max, o)?;
            for f in ready.files {
                self.store.adopt(f, None, 1).unwrap();
            }
            Ok(ready.attachment)
        }

        fn read(&self, id: &pooch_wire::file::FileId, key: &FileKey) -> Vec<u8> {
            let mut r = self.store.reader(id, key).unwrap();
            r.read_all(u64::MAX).unwrap()
        }
    }

    #[test]
    fn a_photo_is_cleaned_previewed_and_encrypted() {
        let mut d = Desk::new();
        let p = d.write("holiday.jpg", &dirty_jpeg(6));
        let seen = inspect(&p, "holiday.jpg").unwrap();
        assert!(seen.cleanable && !seen.may_hide_details && seen.preview.is_some());
        let a = d.send(&p, u64::MAX, &Options::default()).unwrap();
        assert_eq!((a.kind.as_str(), a.dims), ("image/jpeg", Some((32, 64))));
        let b = d.read(&a.id, &a.key);
        assert!(!b.windows(SECRET.len()).any(|w| w == SECRET));
        let t = a.thumb.unwrap();
        let b = d.read(&t.id, &t.key);
        assert!(!b.windows(SECRET.len()).any(|w| w == SECRET));
    }

    #[test]
    fn keep_original_leaves_the_bytes_identical() {
        let mut d = Desk::new();
        let original = dirty_jpeg(6);
        let p = d.write("holiday.jpg", &original);
        let keep = Options {
            keep_original: true,
            ..Options::default()
        };
        let a = d.send(&p, u64::MAX, &keep).unwrap();
        assert_eq!(d.read(&a.id, &a.key), original);
        // The preview never carries details, whatever was chosen.
        let t = a.thumb.unwrap();
        let b = d.read(&t.id, &t.key);
        assert!(!b.windows(SECRET.len()).any(|w| w == SECRET));
    }

    #[test]
    fn files_pooch_cant_clean_are_flagged() {
        let d = Desk::new();
        for (name, b, flagged) in [
            ("a.pdf", &b"%PDF-1.7 hello"[..], true),
            ("a.heic", b"\0\0\0\x18ftypheic\0\0\0\0", true),
            ("a.mp4", b"\0\0\0\x18ftypisom\0\0\0\0", true),
            ("a.docx", b"PK\x03\x04....[Content_Types].xml", true),
            ("broken.jpg", &[0xFF, 0xD8, 0xFF, 0xE0, 1, 2], true),
            ("a.txt", b"just words", false),
        ] {
            let i = inspect(&d.write(name, b), name).unwrap();
            assert_eq!(i.may_hide_details, flagged, "{name}");
            assert!(!i.cleanable, "{name}");
        }
    }

    #[test]
    fn a_file_of_exactly_the_limit_goes_and_one_byte_more_doesnt() {
        let mut d = Desk::new();
        let limit = 100_000;
        let p = d.write("full.bin", &vec![0; limit as usize]);
        assert_eq!(d.send(&p, limit, &Options::default()).unwrap().size, limit);
        let p = d.write("over.bin", &vec![0; limit as usize + 1]);
        let e = d.send(&p, limit, &Options::default()).unwrap_err();
        assert_eq!(e, FilesError::TooBig { max: limit });
        let p = d.write("empty.bin", b"");
        assert_eq!(inspect(&p, "empty.bin"), Err(FilesError::Empty));
        assert_eq!(
            d.send(&p, limit, &Options::default()),
            Err(FilesError::Empty)
        );
    }

    #[test]
    fn a_disguised_or_oversized_picture_is_a_plain_file() {
        let mut d = Desk::new();
        let svg = b"<svg xmlns='http://www.w3.org/2000/svg' onload='alert(1)'/>";
        let p = d.write("cute.png", svg);
        let a = d.send(&p, u64::MAX, &Options::default()).unwrap();
        assert_eq!((a.kind.as_str(), a.dims), ("image/svg+xml", None));
        assert!(a.thumb.is_none());
        let p = d.write("bomb.png", &png_claiming(60_000, 60_000));
        let a = d.send(&p, u64::MAX, &Options::default()).unwrap();
        assert!(a.thumb.is_none() && a.dims.is_none());
    }

    #[test]
    fn long_descriptions_are_cut_on_a_character() {
        assert_eq!(clip("aé", 2), "a");
        assert_eq!(clip("aé", 3), "aé");
    }
}
