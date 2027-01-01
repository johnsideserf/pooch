//! # pooch-wire
//!
//! Entry types, the kind registry and the deterministic CBOR encoding
//! (protocol-outline §5.2, §10, §15, §16), plus the causal-graph helpers
//! that every layer above uses to reason about "happened before".
//!
//! - [`Entry`] / [`SignedEntry`]: the 14 entry fields, signing, and strict
//!   decoding that rejects any non-canonical encoding and verifies the
//!   signature over the received bytes.
//! - [`Kind`]: the registry, with the critical/optional flag in the code's
//!   low bit so that unknown kinds can be classified.
//! - [`body`]: one body type per known kind.
//! - [`envelope`]: the sealed form of an encrypted content body and the
//!   key log's ID (spike 4).
//! - [`mod@file`]: attachments, file manifests and the file channel's messages
//!   (spike 9).
//! - [`dag`]: a per-log causal graph (reachability, concurrency,
//!   deterministic topological order).
//! - [`label`]: the verdict on one entry, as both conflict resolvers give it.
//! - [`codec`]: the strict deterministic-CBOR helpers, shared with the
//!   sync messages in `pooch-sync`.
//! - [`statement`]: heads statements, signed by sequencers (spike 2;
//!   spike 8 adds the signer and the chain link that anchoring needs).
//!
//! The CDDL for the encoding is in `cddl/entry.cddl`; golden vectors are in
//! `tests/vectors/`.

mod entry;
mod kind;

pub mod body;
pub mod codec;
pub mod dag;
pub mod envelope;
pub mod file;
pub mod label;
pub mod posted;
pub mod statement;

use core::fmt;

pub use entry::{Entry, MAX_CITED, PROTOCOL_VERSION, SignedEntry};
pub use kind::{FIRST_LEVEL, Kind, KindInfo, LEVEL, LogClass, REGISTRY};
pub use pooch_crypto::Hash;

/// An entry ID: BLAKE3 of the full encoded entry.
pub type EntryId = Hash;
/// A per-community identity ID: the entry ID of its genesis.
pub type IdentityId = Hash;
/// A community ID: the entry ID of the community genesis.
pub type CommunityId = Hash;
/// A channel ID: the entry ID of its `channel_create`.
pub type ChannelId = Hash;
/// A log ID: community ID (membership log), channel ID, thread ID, DM ID,
/// or the key log's derived ID.
pub type LogId = Hash;

/// Encoding and decoding errors.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WireError {
    /// Malformed CBOR (from `minicbor`).
    Cbor(String),
    /// Well-formed CBOR with the wrong structure.
    Shape(String),
    /// An indefinite-length item.
    Indefinite,
    /// Bytes left over after the value.
    TrailingBytes,
    /// Valid CBOR, but not the canonical encoding of its value.
    NonCanonical,
    /// A set-like list that is not strictly ascending.
    UnsortedSet,
    /// A protocol version this build does not speak.
    UnsupportedVersion(u32),
    /// An algorithm ID not in the registry (family, ID).
    UnknownAlg(&'static str, u16),
    /// A body for a kind this build does not know.
    UnknownKind(Kind),
    /// The signature did not verify.
    Signature(pooch_crypto::VerifyError),
}

impl fmt::Display for WireError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WireError::Cbor(m) => write!(f, "malformed CBOR: {m}"),
            WireError::Shape(m) => write!(f, "unexpected structure: {m}"),
            WireError::Indefinite => f.write_str("indefinite-length items are not allowed"),
            WireError::TrailingBytes => f.write_str("trailing bytes after the value"),
            WireError::NonCanonical => f.write_str("not the canonical encoding"),
            WireError::UnsortedSet => f.write_str("set is not sorted or has duplicates"),
            WireError::UnsupportedVersion(v) => write!(f, "unsupported protocol version {v}"),
            WireError::UnknownAlg(fam, id) => write!(f, "unknown {fam} algorithm {id}"),
            WireError::UnknownKind(k) => write!(f, "unknown kind {}", k.0),
            WireError::Signature(e) => write!(f, "bad signature: {e}"),
        }
    }
}

impl std::error::Error for WireError {}
