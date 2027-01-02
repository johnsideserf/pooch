//! # pooch-group
//!
//! End-to-end encryption for Pooch (protocol-outline §7, §8; spike 4):
//! MLS groups that follow the membership log, Commits sequenced through
//! the key log, period keys for message bodies, and history grants.
//!
//! - **Suite.** MLS `0x0010`, `MLS_128_MLKEM768X25519_AES128GCM_SHA256_Ed25519`
//!   (X-Wing hybrid ML-KEM-768 + X25519 HPKE, AES-128-GCM, SHA-256,
//!   Ed25519), via openmls with the libcrux provider. Pooch's registry
//!   calls it `mls = 1` ([`mls::CIPHERSUITE`]).
//! - **Groups** ([`ids`]): one per channel (open or restricted), one per
//!   DM. Leaves are devices; [`roster`] says which.
//! - **Ordering** ([`chain`]): Commits are proposed as key-log entries and
//!   count once a sequencer orders them; members walk one chain.
//! - **Engine** ([`Engine`]): per device per community; follows chains,
//!   sequences, commits, grants history, seals and opens bodies.
//! - **Period keys** ([`period`]): from the MLS exporter, per channel per
//!   epoch per week; sealed bodies use XChaCha20-Poly1305 (`aead = 2`).
//! - **History** ([`history`]): period keys HPKE-sealed to a joiner's key
//!   package: the period current at its add, plus older ones under the
//!   history setting.
//! - **Re-posts** ([`Engine::reposts_due`]): entries sealed on a losing
//!   branch are sealed again by their author, naming the first entry.
//! - **Storage** ([`storage`], spike 5): Pooch's own implementation of
//!   openmls's storage trait. Values live in memory with change tracking;
//!   [`Engine::take_changes`] hands the caller only what changed, as one
//!   `pooch-store` transaction, and [`Engine::from_records`] loads it back
//!   (layout in the `persist` module docs). [`Engine::encode`] /
//!   [`Engine::decode`] pack all records into one blob (simulator).
//!
//! Sans-IO: nothing here touches the network or the disk. openmls draws
//! randomness from the OS, so byte-level outputs (Commits, key packages)
//! differ run to run even in the deterministic simulator; what is
//! deterministic is every decision made from the log.

pub mod blob;
pub mod chain;
mod clock;
mod engine;
pub mod history;
pub mod ids;
pub mod kept;
pub mod mls;
mod pack;
pub mod period;
mod persist;
mod provider;
pub mod roster;
mod sealed;
pub mod storage;

pub use engine::{
    Blocked, Config, DEFAULT_DELAY_MS, Engine, FORK_WINDOW_MS, Repost, key_entry, key_entry_raw,
};
pub use history::HistoryPolicy;
pub use ids::{GroupKind, group_of};
pub use persist::Records;
pub use roster::Leaf;

use std::fmt;

/// Errors from the group engine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GroupError {
    /// openmls refused an operation.
    Mls(String),
    /// A Commit by this very device, and nothing is prepared for it.
    NotPrepared,
    /// A crypto primitive failed.
    Crypto,
    /// The OS random source failed.
    Random,
    /// MLS state could not be loaded from its storage.
    Storage,
    /// Persisted engine state did not decode.
    Decode(String),
}

impl fmt::Display for GroupError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            GroupError::Mls(e) => write!(f, "MLS: {e}"),
            GroupError::NotPrepared => f.write_str("the private half of an own commit is missing"),
            GroupError::Crypto => f.write_str("crypto failure"),
            GroupError::Random => f.write_str("no randomness"),
            GroupError::Storage => f.write_str("MLS storage unavailable"),
            GroupError::Decode(e) => write!(f, "bad group state: {e}"),
        }
    }
}

impl std::error::Error for GroupError {}
