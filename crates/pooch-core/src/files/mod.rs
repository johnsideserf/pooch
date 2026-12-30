//! Files (spike 9): uploading, serving, downloading and deleting them. The
//! design is in `docs/poc/spike-9.md`; the pieces, their hashes and the
//! on-disk store are in `pooch-files`, the messages in
//! [`pooch_wire::file`].
//!
//! - `index`: which entries use which stored file, read from the
//!   references entries carry in the clear. The server and members share
//!   the rules.
//! - `flow`: how many pieces may be on their way at once, so that chat
//!   isn't held up.
//! - `host`: the server: who may upload and fetch, the limits, and
//!   deleting what nothing uses.
//! - [`member`]: a member's uploads (tied to the outbox) and downloads.
//! - [`kept`]: how much of that stays on the member's device (spike 11).

pub(crate) mod flow;
pub(crate) mod host;
pub(crate) mod index;
pub mod kept;
pub mod member;
#[cfg(test)]
mod tests;

use pooch_wire::file::FileMsg;
use serde::{Deserialize, Serialize};

use crate::control::CH_FILE;
use crate::error::CoreError;

/// One megabyte, as Pooch counts it.
pub const MB: u64 = 1024 * 1024;

/// Smallest per-file limit a host can set: room for any preview.
pub const MIN_MAX_FILE: u64 = MB;

/// The host's limits on files, in bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileLimits {
    /// Largest single file.
    pub max_file: u64,
    /// Most storage all files together may take.
    pub max_total: u64,
}

impl Default for FileLimits {
    fn default() -> Self {
        FileLimits {
            max_file: 100 * MB,
            max_total: 10 * 1024 * MB,
        }
    }
}

impl FileLimits {
    /// Fails if the limits make no sense together.
    pub fn check(&self) -> Result<(), CoreError> {
        if self.max_file < MIN_MAX_FILE {
            return Err(CoreError::Cannot(
                "The largest file has to be at least 1 MB.".into(),
                "Choose a larger size.",
            ));
        }
        if self.max_total < self.max_file {
            return Err(CoreError::Cannot(
                "The storage for all files has to be at least as large as one file.".into(),
                "Allow more storage, or smaller files.",
            ));
        }
        Ok(())
    }
}

/// Folder of a profile's files.
pub const DIR: &str = "files";

/// A file channel frame.
pub(crate) fn frame(m: &FileMsg) -> Vec<u8> {
    let mut out = vec![CH_FILE];
    out.extend_from_slice(&m.encode());
    out
}
