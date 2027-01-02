//! Whole-file writes that survive a crash, and owner-only key files.
//!
//! [`write_atomic`] writes a temporary file next to the target, `fsync`s
//! it, renames it over the target and `fsync`s the directory, so a reader
//! sees either the old contents or the new ones, never a mix.
//!
//! With [`Privacy::OwnerOnly`] the temporary file is *created* with mode
//! `0600` on Unix, so the secret is never readable by others, even for a
//! moment. On Windows there are no Unix modes: files inherit the ACLs of
//! the per-user data directory, which only the user (and administrators)
//! can read. [`check_private`] reports [`PrivacyCheck::NotChecked`] there
//! rather than pretending.

use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;

use crate::StoreError;

/// Who may read a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Privacy {
    /// Normal permissions.
    Normal,
    /// Owner only (`0600` on Unix). For keys and invite secrets.
    OwnerOnly,
}

/// The result of [`check_private`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrivacyCheck {
    /// Only the owner can read or write it.
    Private,
    /// Others can read or write it (Unix mode bits shown).
    Exposed(u32),
    /// The platform has no Unix modes (Windows); not checked.
    NotChecked,
}

/// Creates a directory (and parents). On Unix new directories are `0700`.
pub fn create_dir_private(dir: &Path) -> Result<(), StoreError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .map_err(|e| StoreError::io(dir, "create the folder", e))
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(dir).map_err(|e| StoreError::io(dir, "create the folder", e))
    }
}

/// `fsync`s a directory so a rename or creation in it is durable. A no-op
/// on platforms where directories cannot be opened as files (Windows).
pub fn sync_dir(dir: &Path) -> Result<(), StoreError> {
    #[cfg(unix)]
    {
        let d = File::open(dir).map_err(|e| StoreError::io(dir, "open the folder", e))?;
        d.sync_all()
            .map_err(|e| StoreError::io(dir, "flush the folder", e))
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
        Ok(())
    }
}

fn open_new(path: &Path, privacy: Privacy) -> std::io::Result<File> {
    let mut o = OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        if privacy == Privacy::OwnerOnly {
            o.mode(0o600);
        }
    }
    #[cfg(not(unix))]
    let _ = privacy;
    o.open(path)
}

/// Replaces `path` with `bytes` atomically and durably.
pub fn write_atomic(path: &Path, bytes: &[u8], privacy: Privacy) -> Result<(), StoreError> {
    replace(path, privacy, |f| f.write_all(bytes))?;
    sync_dir(path.parent().unwrap_or_else(|| Path::new(".")))
}

/// The same with what `write` writes, and only up to where the new file has
/// the name: if this fails, the old one is still there. The folder has to be
/// flushed after it.
pub(crate) fn replace(
    path: &Path,
    privacy: Privacy,
    write: impl FnOnce(&mut File) -> std::io::Result<()>,
) -> Result<(), StoreError> {
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
    let suffix = pooch_crypto::random_bytes::<6>()
        .map(|b| pooch_crypto::to_hex(&b))
        .unwrap_or_else(|_| std::process::id().to_string());
    let tmp = dir.join(format!(".{name}.tmp-{suffix}"));
    let result = (|| {
        let mut f = open_new(&tmp, privacy).map_err(|e| StoreError::io(&tmp, "create", e))?;
        write(&mut f).map_err(|e| StoreError::io(&tmp, "write", e))?;
        f.sync_all().map_err(|e| StoreError::io(&tmp, "flush", e))?;
        drop(f);
        std::fs::rename(&tmp, path).map_err(|e| StoreError::io(path, "replace", e))
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// Reads a whole file; `Ok(None)` if it does not exist.
pub fn read_optional(path: &Path) -> Result<Option<Vec<u8>>, StoreError> {
    match std::fs::read(path) {
        Ok(b) => Ok(Some(b)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(StoreError::io(path, "read", e)),
    }
}

/// How much is given up where a disk can't read.
const BLOCK: usize = 4096;

/// Reads a file of which parts may be unreadable, as on a disk with a bad
/// sector: there it has zeros. Also how many such blocks there are.
/// Nothing if it does not exist.
pub fn read_what_can(path: &Path) -> Result<(Vec<u8>, usize), StoreError> {
    let mut file = match File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok((Vec::new(), 0)),
        Err(e) => return Err(StoreError::io(path, "open", e)),
    };
    let mut all = Vec::new();
    if file.read_to_end(&mut all).is_ok() {
        return Ok((all, 0));
    }
    let len = file.metadata();
    let len = len.map_err(|e| StoreError::io(path, "read", e))?.len();
    all.clear();
    all.resize(usize::try_from(len).unwrap_or(0), 0);
    let mut bad = 0;
    for (n, block) in all.chunks_mut(BLOCK).enumerate() {
        let at = SeekFrom::Start((n * BLOCK) as u64);
        if file.seek(at).and_then(|_| file.read_exact(block)).is_err() {
            block.fill(0);
            bad += 1;
        }
    }
    Ok((all, bad))
}

/// Checks that only the owner can read and write `path`.
pub fn check_private(path: &Path) -> Result<PrivacyCheck, StoreError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let meta = std::fs::metadata(path).map_err(|e| StoreError::io(path, "inspect", e))?;
        let mode = meta.permissions().mode() & 0o777;
        Ok(if mode & 0o077 == 0 {
            PrivacyCheck::Private
        } else {
            PrivacyCheck::Exposed(mode)
        })
    }
    #[cfg(not(unix))]
    {
        std::fs::metadata(path).map_err(|e| StoreError::io(path, "inspect", e))?;
        Ok(PrivacyCheck::NotChecked)
    }
}

/// Makes an existing file owner-only (Unix); a no-op elsewhere.
pub fn make_private(path: &Path) -> Result<(), StoreError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
            .map_err(|e| StoreError::io(path, "protect", e))
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atomic_write_replaces_and_leaves_no_temp_files() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("config.json");
        write_atomic(&p, b"one", Privacy::Normal).unwrap();
        write_atomic(&p, b"two", Privacy::Normal).unwrap();
        assert_eq!(read_optional(&p).unwrap().as_deref(), Some(&b"two"[..]));
        let names: Vec<_> = std::fs::read_dir(d.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names.len(), 1, "{names:?}");
        assert_eq!(read_optional(&d.path().join("missing")).unwrap(), None);
    }

    #[test]
    fn key_files_are_owner_only() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("device.key");
        write_atomic(&p, &[1; 32], Privacy::OwnerOnly).unwrap();
        let check = check_private(&p).unwrap();
        if cfg!(unix) {
            assert_eq!(check, PrivacyCheck::Private);
        } else {
            assert_eq!(check, PrivacyCheck::NotChecked);
        }
    }

    #[cfg(unix)]
    #[test]
    fn exposed_files_are_reported_and_fixed() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("device.key");
        std::fs::write(&p, [1; 32]).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(check_private(&p).unwrap(), PrivacyCheck::Exposed(0o644));
        make_private(&p).unwrap();
        assert_eq!(check_private(&p).unwrap(), PrivacyCheck::Private);
    }
}
