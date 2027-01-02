//! # pooch-store
//!
//! **POC-grade** persistence, so a host or member survives restarts
//! (spike 3). It is deliberately simple and has no database dependency:
//!
//! - [`EntryLog`]: an append-only log of encoded entries, one per
//!   community and profile. [`FileLog`] frames each record with its length
//!   and a checksum and `fsync`s every batch, so a crash can only leave a
//!   torn record at the end, which [`FileLog::open`] detects, cuts off and
//!   reports. [`MemLog`] is the same contract in memory, for tests.
//! - [`files`]: whole-file writes that are atomic (write a temporary file,
//!   `fsync`, rename, `fsync` the directory). Key files are created
//!   owner-only (`0600`) on Unix. Windows has no Unix modes; files there
//!   rely on the per-user data directory's default ACLs, and
//!   [`files::check_private`] says it could not check.
//! - [`paths`]: the OS data directory (`directories`), overridable with a
//!   flag or the `POOCH_DATA_DIR` environment variable.
//! - [`ProfileLock`]: one process per profile at a time.
//! - [`KvStore`] (spike 5): a small transactional key-value file for
//!   device state (MLS group state, the outbox). One record is one
//!   transaction, so a crash rolls back at most the transaction being
//!   written; the file is owner-only and compacts itself atomically.
//!
//! What it is not, yet (protocol-outline §3 plans SQLite, encrypted at
//! rest, key in the OS keystore): there is no encryption at rest, no
//! keystore and no index. Every start replays the whole entry log.

pub mod files;
mod kv;
mod lock;
mod log;
pub mod paths;

use std::fmt;
use std::path::PathBuf;

pub use kv::{
    End, KvOp, KvStore, MAX_TXN, Replaced, Value, apply_ops, goes_on, salvage, salvage_each,
};
pub use lock::ProfileLock;
pub use log::{EntryLog, FileLog, MAX_RECORD, MemLog, Opened, Repair};

/// Storage errors. Each carries the path involved and a plain-language
/// message (protocol-outline §2: errors explain themselves).
#[derive(Debug)]
pub enum StoreError {
    /// An operating-system I/O error.
    Io {
        /// The file or directory.
        path: PathBuf,
        /// What we were doing.
        doing: &'static str,
        /// The OS error.
        source: std::io::Error,
    },
    /// The file exists but is not a Pooch log (wrong header).
    NotAPoochLog(PathBuf),
    /// Another Pooch process holds this profile.
    Locked(PathBuf),
    /// No data directory could be found for this user.
    NoDataDir,
    /// A file's contents could not be read as expected.
    Corrupt {
        /// The file.
        path: PathBuf,
        /// What is wrong.
        what: String,
    },
}

impl StoreError {
    /// A stable code for diagnostics.
    pub fn code(&self) -> &'static str {
        match self {
            StoreError::Io { .. } => "store.io",
            StoreError::NotAPoochLog(_) => "store.not_a_log",
            StoreError::Locked(_) => "store.locked",
            StoreError::NoDataDir => "store.no_data_dir",
            StoreError::Corrupt { .. } => "store.corrupt",
        }
    }

    pub(crate) fn io(
        path: impl Into<PathBuf>,
        doing: &'static str,
        source: std::io::Error,
    ) -> Self {
        StoreError::Io {
            path: path.into(),
            doing,
            source,
        }
    }
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StoreError::Io {
                path,
                doing,
                source,
            } => {
                let why = match source.kind() {
                    std::io::ErrorKind::PermissionDenied => "permission was denied",
                    std::io::ErrorKind::NotFound => "it does not exist",
                    std::io::ErrorKind::StorageFull => "the disk is full",
                    std::io::ErrorKind::ReadOnlyFilesystem => "the disk is read-only",
                    _ => "the system reported an error",
                };
                write!(
                    f,
                    "Pooch could not {doing} {} because {why} ({source}).",
                    path.display()
                )
            }
            StoreError::NotAPoochLog(p) => write!(
                f,
                "{} is not a Pooch data file. Pooch left it alone.",
                p.display()
            ),
            StoreError::Locked(p) => write!(
                f,
                "Another Pooch program is already using {}. Close it, or wait for it to finish.",
                p.display()
            ),
            StoreError::NoDataDir => f.write_str(
                "Pooch could not find a folder to keep its data in. Set POOCH_DATA_DIR to a folder you own.",
            ),
            StoreError::Corrupt { path, what } => {
                write!(f, "{} is damaged: {what}.", path.display())
            }
        }
    }
}

impl std::error::Error for StoreError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            StoreError::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}
