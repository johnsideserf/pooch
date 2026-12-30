//! # pooch-files
//!
//! Everything about files that isn't networking (spike 9; the design is in
//! `docs/poc/spike-9.md`).
//!
//! - [`seal`]: cutting a file into chunks, sealing and opening them.
//! - [`store`]: [`store::FileStore`], the pieces of files on disk. The
//!   server keeps uploads in one, a member keeps their own files and what
//!   they downloaded. It holds only encrypted chunks, and checks each
//!   against its hash on the way in and on the way out.
//! - [`stage`]: from a file on this device to encrypted pieces plus the
//!   [`pooch_wire::file::Attachment`] that goes in the message.
//! - [`sniff`]: what a file is, from its first bytes.
//! - [`clean`]: removing hidden details from pictures without touching the
//!   pixels.
//! - [`picture`]: reading a picture's size safely, and making previews.
//! - [`name`]: making file names safe.
//! - [`save`]: writing an opened file to a folder without overwriting.

pub mod clean;
pub mod name;
pub mod picture;
pub mod save;
pub mod seal;
pub mod sniff;
pub mod stage;
pub mod store;

use core::fmt;
use std::path::Path;

/// Why a file operation failed. `Display` is plain language.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FilesError {
    /// The file has no content.
    Empty,
    /// Over the size limit.
    TooBig {
        /// The limit in bytes.
        max: u64,
    },
    /// The file changed while it was read.
    Changed,
    /// A piece didn't match its hash, or didn't open.
    Damaged,
    /// Not all of the file is here.
    Incomplete,
    /// No such file in the store.
    Unknown,
    /// The operating system's random generator failed.
    NoRandomness,
    /// Reading or writing failed.
    Io {
        /// What Pooch was doing.
        doing: String,
        /// The system's words.
        error: String,
    },
}

impl FilesError {
    pub(crate) fn io(doing: &str, path: &Path, e: &std::io::Error) -> FilesError {
        FilesError::Io {
            doing: format!("{doing} {}", path.display()),
            error: e.to_string(),
        }
    }

    /// A stable code.
    pub fn code(&self) -> &'static str {
        match self {
            FilesError::Empty => "file.empty",
            FilesError::TooBig { .. } => "file.too_big",
            FilesError::Changed => "file.changed",
            FilesError::Damaged => "file.damaged",
            FilesError::Incomplete => "file.incomplete",
            FilesError::Unknown => "file.unknown",
            FilesError::NoRandomness => "random",
            FilesError::Io { .. } => "file.io",
        }
    }
}

impl fmt::Display for FilesError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FilesError::Empty => f.write_str("That file is empty, so there's nothing to send."),
            FilesError::TooBig { max } => write!(
                f,
                "That file is too big. This community takes files up to {}.",
                size_words(*max)
            ),
            FilesError::Changed => {
                f.write_str("That file changed while Pooch was reading it. Try again.")
            }
            FilesError::Damaged => {
                f.write_str("This file didn't arrive as it was sent, so Pooch won't open it.")
            }
            FilesError::Incomplete => f.write_str("This file hasn't finished downloading."),
            FilesError::Unknown => f.write_str("This file isn't on this device."),
            FilesError::NoRandomness => {
                f.write_str("This computer couldn't provide random numbers for encryption.")
            }
            FilesError::Io { doing, error } => write!(f, "Pooch couldn't {doing}: {error}"),
        }
    }
}

impl std::error::Error for FilesError {}

impl From<pooch_store::StoreError> for FilesError {
    fn from(e: pooch_store::StoreError) -> Self {
        FilesError::Io {
            doing: "use its files folder".into(),
            error: e.to_string(),
        }
    }
}

/// A size for people: `512 bytes`, `1.4 MB`, `100 MB`. 1 MB is 1,048,576
/// bytes, as in every limit Pooch states.
pub fn size_words(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    if bytes < 1024 {
        return format!("{bytes} byte{}", if bytes == 1 { "" } else { "s" });
    }
    let mut unit = 0;
    let mut div = 1024u64;
    while unit + 1 < UNITS.len() && bytes / div >= 1024 {
        div *= 1024;
        unit += 1;
    }
    // Rounded down, so a file just over a limit never reads as the limit.
    let tenths = u128::from(bytes) * 10 / u128::from(div);
    let (whole, tenth) = (tenths / 10, tenths % 10);
    if whole >= 100 || tenth == 0 {
        format!("{whole} {}", UNITS[unit])
    } else {
        format!("{whole}.{tenth} {}", UNITS[unit])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_read_naturally() {
        for (n, s) in [
            (1, "1 byte"),
            (900, "900 bytes"),
            (1024, "1 KB"),
            (1536, "1.5 KB"),
            (100 * 1024 * 1024, "100 MB"),
            (10 * 1024 * 1024 * 1024, "10 GB"),
            (1_500_000, "1.4 MB"),
        ] {
            assert_eq!(size_words(n), s, "{n}");
        }
    }
}
