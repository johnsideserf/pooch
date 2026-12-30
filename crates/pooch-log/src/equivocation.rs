//! Equivocation proofs (§5.2, threat-model §6.4).
//!
//! `seq` is a per-device counter, per community. Two *different* entries
//! signed by the same device with the same `seq` prove the device signed
//! conflicting histories: a stolen key, or a broken client. The proof is
//! self-contained (both signed entries), so anyone can check it without
//! trusting whoever reported it.
//!
//! Spike 1 keeps both entries (dropping one would make the result depend
//! on arrival order) and reports the proof; the warning and the one-tap
//! revoke are UI work.

use pooch_crypto::PublicKey;
use pooch_wire::{SignedEntry, WireError};

/// Two different entries with the same `(device, seq)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EquivocationProof {
    /// The entry seen first.
    pub first: SignedEntry,
    /// The conflicting entry.
    pub second: SignedEntry,
}

impl EquivocationProof {
    /// The device that equivocated.
    pub fn device(&self) -> PublicKey {
        self.first.entry().device
    }

    /// The reused sequence number.
    pub fn seq(&self) -> u64 {
        self.first.entry().seq
    }

    /// Checks the proof from raw bytes: both entries decode and verify, are
    /// signed by the same device with the same `seq`, and differ.
    pub fn verify(first: &[u8], second: &[u8]) -> Result<bool, WireError> {
        let a = SignedEntry::decode(first)?;
        let b = SignedEntry::decode(second)?;
        Ok(a.id() != b.id()
            && a.entry().device == b.entry().device
            && a.entry().seq == b.entry().seq)
    }
}
