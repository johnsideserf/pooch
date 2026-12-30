//! One process per profile.
//!
//! Two processes appending to one entry log, or signing with one device
//! key, would corrupt the log or reuse a `seq` (an accidental
//! equivocation). [`ProfileLock`] takes an exclusive OS file lock on
//! `<profile>/lock` (`flock` on Unix, `LockFileEx` on Windows, through
//! `std::fs::File::try_lock`). The OS releases it when the process exits,
//! even after a crash, so there are no stale locks to clean up.

use std::fs::{File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};

use crate::StoreError;

/// An exclusive lock on a profile directory, held until dropped.
#[derive(Debug)]
pub struct ProfileLock {
    _file: File,
    path: PathBuf,
}

impl ProfileLock {
    /// Locks `dir`, failing at once with [`StoreError::Locked`] if another
    /// process holds it.
    pub fn acquire(dir: &Path) -> Result<ProfileLock, StoreError> {
        let path = dir.join("lock");
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)
            .map_err(|e| StoreError::io(&path, "open", e))?;
        match file.try_lock() {
            Ok(()) => Ok(ProfileLock { _file: file, path }),
            Err(TryLockError::WouldBlock) => Err(StoreError::Locked(dir.to_path_buf())),
            Err(TryLockError::Error(e)) => Err(StoreError::io(&path, "lock", e)),
        }
    }

    /// The lock file.
    pub fn path(&self) -> &Path {
        &self.path
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn second_lock_is_refused_until_the_first_is_dropped() {
        let d = tempfile::tempdir().unwrap();
        let a = ProfileLock::acquire(d.path()).unwrap();
        assert!(matches!(
            ProfileLock::acquire(d.path()),
            Err(StoreError::Locked(_))
        ));
        drop(a);
        assert!(ProfileLock::acquire(d.path()).is_ok());
    }
}
