//! The openmls provider: libcrux crypto, one [`MlsStorage`] per group, and
//! the device key as the MLS signer.
//!
//! **Storage.** Each group keeps its own [`MlsStorage`] (Pooch's
//! implementation of openmls's storage trait, see [`crate::storage`]), and
//! the device keeps one more for its key package. The engine snapshots a
//! group's storage before applying a Commit (to roll back if a fork
//! loses), and the caller flushes every storage's changes to disk in one
//! transaction per step.
//!
//! **Signer.** A leaf's signature key is the device's Ed25519 key from the
//! identity chain. Domain separation from Pooch's own signatures: MLS
//! signs `SignContent` (RFC 9420 §5.1.2), whose first byte is the
//! variable-length size of an `"MLS 1.0 …"` label (0x00–0x3f for every
//! label MLS defines); every Pooch device-key signature covers canonical
//! CBOR that starts with a map or array header (0x80–0xbf). The two
//! message spaces never overlap.

use openmls_libcrux_crypto::CryptoProvider;
use openmls_traits::OpenMlsProvider;
use openmls_traits::signatures::{Signer, SignerError};
use openmls_traits::types::SignatureScheme;
use pooch_crypto::SigningKey;

use crate::storage::MlsStorage;

/// Crypto plus one storage.
pub(crate) struct Prov<'a> {
    pub(crate) crypto: &'a CryptoProvider,
    pub(crate) storage: &'a MlsStorage,
}

impl OpenMlsProvider for Prov<'_> {
    type CryptoProvider = CryptoProvider;
    type RandProvider = CryptoProvider;
    type StorageProvider = MlsStorage;

    fn storage(&self) -> &MlsStorage {
        self.storage
    }

    fn crypto(&self) -> &CryptoProvider {
        self.crypto
    }

    fn rand(&self) -> &CryptoProvider {
        self.crypto
    }
}

/// The device key as an MLS signer.
pub(crate) struct DeviceSigner<'a>(pub(crate) &'a SigningKey);

impl Signer for DeviceSigner<'_> {
    fn sign(&self, payload: &[u8]) -> Result<Vec<u8>, SignerError> {
        Ok(self.0.sign(payload).0.to_vec())
    }

    fn signature_scheme(&self) -> SignatureScheme {
        SignatureScheme::ED25519
    }
}
