//! Saving an opened file to a folder: never over another file, never
//! executable, never opened. The name is made safe first.
//!
//! On Windows a saved file gets the system's "from the internet" mark, so
//! opening `photo.jpg.exe` brings up the usual warning. On macOS the system
//! puts its own mark on everything the desktop app writes
//! (`LSFileQuarantineEnabled` in the app's `Info.plist`).

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::FilesError;
use crate::name::{numbered, safe_name};
use crate::store::Reader;

/// Names tried before giving up: `photo.jpg`, `photo (1).jpg`, ...
const TRIES: u32 = 10_000;

/// Creates a new, empty file called `name` or, if that is taken, with the
/// next free number.
fn reserve(folder: &Path, name: &str) -> Result<PathBuf, FilesError> {
    for n in 0..TRIES {
        let path = folder.join(if n == 0 {
            name.to_string()
        } else {
            numbered(name, n)
        });
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(_) => return Ok(path),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            // Windows says "access denied" for a folder of that name.
            Err(_) if path.exists() => {}
            Err(e) => return Err(FilesError::io("save to", &path, &e)),
        }
    }
    Err(FilesError::Io {
        doing: format!("save to {}", folder.display()),
        error: "there are too many files with that name".into(),
    })
}

/// Decrypts the file into `folder`, calling `progress` with the bytes done
/// so far. Returns where it went. The final name appears complete or not
/// at all (but for an empty placeholder while it is being written).
pub fn save(
    reader: &mut Reader,
    folder: &Path,
    name: &str,
    progress: &mut dyn FnMut(u64),
) -> Result<PathBuf, FilesError> {
    let suffix = pooch_crypto::random_bytes::<6>().map_err(|_| FilesError::NoRandomness)?;
    let part = folder.join(format!(".pooch-{}.part", pooch_crypto::to_hex(&suffix)));
    let written = write_part(reader, &part, progress);
    let result = put_in_place(written, &part, folder, name);
    if cfg!(windows)
        && let Ok(path) = &result
    {
        mark_from_internet(path);
    }
    result
}

/// Saves something of the person's own that nobody else on this computer
/// may read (spike 17): `0600` on Unix from the first byte on. On Windows
/// it is as private as `folder`.
pub fn save_private(folder: &Path, name: &str, bytes: &[u8]) -> Result<PathBuf, FilesError> {
    let suffix = pooch_crypto::random_bytes::<6>().map_err(|_| FilesError::NoRandomness)?;
    let part = folder.join(format!(".pooch-{}.part", pooch_crypto::to_hex(&suffix)));
    let mut o = OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    let written = o
        .open(&part)
        .and_then(|mut f| f.write_all(bytes).and_then(|()| f.sync_all()))
        .map_err(|e| FilesError::io("save to", &part, &e));
    put_in_place(written, &part, folder, name)
}

/// Gives `part` its final name, or removes it if something went wrong.
fn put_in_place(
    written: Result<(), FilesError>,
    part: &Path,
    folder: &Path,
    name: &str,
) -> Result<PathBuf, FilesError> {
    let result = written.and_then(|()| {
        let path = reserve(folder, &safe_name(name))?;
        // The placeholder is ours, so replacing it overwrites nobody.
        std::fs::rename(part, &path)
            .map_err(|e| {
                let _ = std::fs::remove_file(&path);
                FilesError::io("save to", &path, &e)
            })
            .map(|()| path)
    });
    if result.is_err() {
        let _ = std::fs::remove_file(part);
    }
    result
}

/// Windows' "from the internet" mark: a small stream beside the file's
/// content. Not every file system has those (a USB stick often doesn't);
/// the file is saved all the same.
fn mark_from_internet(path: &Path) {
    // Whole, so that a one-letter name isn't taken for a drive.
    let Ok(path) = std::path::absolute(path) else {
        return;
    };
    let mut stream = path.into_os_string();
    stream.push(":Zone.Identifier");
    let _ = std::fs::write(stream, "[ZoneTransfer]\r\nZoneId=3\r\n");
}

fn write_part(
    reader: &mut Reader,
    part: &Path,
    progress: &mut dyn FnMut(u64),
) -> Result<(), FilesError> {
    let io = |e: std::io::Error| FilesError::io("save to", part, &e);
    let mut f: File = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(part)
        .map_err(io)?;
    let mut done = 0;
    for i in 0..reader.chunks() {
        let c = reader.chunk(i)?;
        f.write_all(&c).map_err(io)?;
        done += c.len() as u64;
        progress(done);
    }
    f.sync_all().map_err(io)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::seal::new_key;
    use crate::store::{FileStore, Staged};

    fn reader(dir: &Path, plain: &[u8]) -> Reader {
        let mut s = FileStore::open(&dir.join("files")).unwrap();
        let key = new_key().unwrap();
        let st = Staged::seal(s.dir(), &mut &plain[..], plain.len() as u64, &key).unwrap();
        let id = s.adopt(st, None, 1).unwrap();
        s.reader(&id, &key).unwrap()
    }

    #[test]
    fn saving_never_overwrites() {
        let d = tempfile::tempdir().unwrap();
        let out = d.path().join("Downloads");
        std::fs::create_dir(&out).unwrap();
        std::fs::write(out.join("photo.jpg"), "mine").unwrap();
        let mut r = reader(d.path(), b"theirs");
        let mut last = 0;
        let a = save(&mut r, &out, "photo.jpg", &mut |n| last = n).unwrap();
        assert_eq!((a, last), (out.join("photo (1).jpg"), 6));
        let b = save(&mut r, &out, "photo.jpg", &mut |_| {}).unwrap();
        assert_eq!(b, out.join("photo (2).jpg"));
        assert_eq!(std::fs::read(out.join("photo.jpg")).unwrap(), b"mine");
        assert_eq!(std::fs::read(b).unwrap(), b"theirs");
        assert_eq!(std::fs::read_dir(&out).unwrap().count(), 3, "no leftovers");
    }

    #[test]
    fn something_private_is_for_nobody_else_and_overwrites_nothing() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("code.txt"), "mine").unwrap();
        let p = save_private(d.path(), "code.txt", b"secret").unwrap();
        assert_eq!(p, d.path().join("code (1).txt"));
        assert_eq!(std::fs::read(&p).unwrap(), b"secret");
        assert_eq!(std::fs::read(d.path().join("code.txt")).unwrap(), b"mine");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&p).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        assert!(save_private(&d.path().join("missing"), "a.txt", b"x").is_err());
        let left = std::fs::read_dir(d.path()).unwrap().count();
        assert_eq!(left, 2, "no leftovers");
    }

    #[test]
    fn a_hostile_name_stays_in_the_folder() {
        let d = tempfile::tempdir().unwrap();
        let out = d.path().join("Downloads");
        std::fs::create_dir(&out).unwrap();
        let mut r = reader(d.path(), b"x");
        for n in [
            "../../evil.sh",
            "/etc/passwd",
            "..\\up.txt",
            "a\u{202E}fdp.exe",
        ] {
            let p = save(&mut r, &out, n, &mut |_| {}).unwrap();
            assert_eq!(p.parent(), Some(out.as_path()), "{n}");
        }
        assert!(out.join("evil.sh").exists() && out.join("afdp.exe").exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(out.join("evil.sh"))
                .unwrap()
                .permissions();
            assert_eq!(mode.mode() & 0o111, 0, "not executable");
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_saved_file_is_marked_as_from_the_internet() {
        let d = tempfile::tempdir().unwrap();
        let mut r = reader(d.path(), b"theirs");
        // The second one gets a number: the mark goes on the final file.
        for name in ["photo.jpg.exe", "photo.jpg.exe", "a"] {
            let p = save(&mut r, d.path(), name, &mut |_| {}).unwrap();
            let mut stream = p.clone().into_os_string();
            stream.push(":Zone.Identifier");
            assert_eq!(
                std::fs::read_to_string(stream).unwrap(),
                "[ZoneTransfer]\r\nZoneId=3\r\n",
                "{}",
                p.display()
            );
            assert_eq!(std::fs::read(&p).unwrap(), b"theirs");
        }
    }

    #[test]
    fn a_failed_save_leaves_nothing() {
        let d = tempfile::tempdir().unwrap();
        let out = d.path().join("Downloads");
        std::fs::create_dir(&out).unwrap();
        let mut r = reader(d.path(), b"x");
        std::fs::remove_dir_all(d.path().join("files")).unwrap();
        assert!(save(&mut r, &out, "a.txt", &mut |_| {}).is_err());
        assert_eq!(std::fs::read_dir(&out).unwrap().count(), 0);
    }
}
