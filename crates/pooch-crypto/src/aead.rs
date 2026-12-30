//! AEADs over the RustCrypto `chacha20poly1305` crate.
//!
//! - [`seal`] / [`open`]: ChaCha20-Poly1305 (RFC 8439, registry
//!   `aead = 1`) with **counter** nonces. Spike 3 uses it for the
//!   device-add channel, under a key both sides derive from the PAKE (see
//!   `pooch-pairing`). Each key is used in one direction only and both
//!   sides count messages, so a nonce is never reused under one key.
//! - [`seal_x`] / [`open_x`]: XChaCha20-Poly1305 (registry `aead = 2`)
//!   with a **random 24-byte nonce** that the caller stores next to the
//!   ciphertext. Spike 4 seals content bodies with it under a channel's
//!   period key, which many senders share for up to a week; 192-bit random
//!   nonces make a repeat negligible without any coordination.

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce, XChaCha20Poly1305, XNonce};

/// Decryption failed: wrong key, wrong nonce, or tampered data.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AeadError;

impl core::fmt::Display for AeadError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("message could not be decrypted (wrong key or tampered)")
    }
}

impl std::error::Error for AeadError {}

fn nonce(counter: u64) -> Nonce {
    let mut n = [0u8; 12];
    n[4..].copy_from_slice(&counter.to_be_bytes());
    Nonce::from(n)
}

/// Encrypts `msg` with associated data `aad` under `key`, using message
/// number `counter` as the nonce.
pub fn seal(key: &[u8; 32], counter: u64, aad: &[u8], msg: &[u8]) -> Result<Vec<u8>, AeadError> {
    let cipher = ChaCha20Poly1305::new(&Key::from(*key));
    cipher
        .encrypt(&nonce(counter), Payload { msg, aad })
        .map_err(|_| AeadError)
}

/// Decrypts what [`seal`] produced.
pub fn open(key: &[u8; 32], counter: u64, aad: &[u8], ct: &[u8]) -> Result<Vec<u8>, AeadError> {
    let cipher = ChaCha20Poly1305::new(&Key::from(*key));
    cipher
        .decrypt(&nonce(counter), Payload { msg: ct, aad })
        .map_err(|_| AeadError)
}

/// Encrypts `msg` with associated data `aad` under `key` and the given
/// 24-byte `nonce` (XChaCha20-Poly1305). The nonce must be random (see
/// [`crate::random_bytes`]) and is stored beside the ciphertext.
pub fn seal_x(
    key: &[u8; 32],
    nonce: &[u8; 24],
    aad: &[u8],
    msg: &[u8],
) -> Result<Vec<u8>, AeadError> {
    let cipher = XChaCha20Poly1305::new(&Key::from(*key));
    cipher
        .encrypt(&XNonce::from(*nonce), Payload { msg, aad })
        .map_err(|_| AeadError)
}

/// Decrypts what [`seal_x`] produced.
pub fn open_x(
    key: &[u8; 32],
    nonce: &[u8; 24],
    aad: &[u8],
    ct: &[u8],
) -> Result<Vec<u8>, AeadError> {
    let cipher = XChaCha20Poly1305::new(&Key::from(*key));
    cipher
        .decrypt(&XNonce::from(*nonce), Payload { msg: ct, aad })
        .map_err(|_| AeadError)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xchacha_round_trip_and_tamper() {
        let k = [7u8; 32];
        let n = [9u8; 24];
        let ct = seal_x(&k, &n, b"aad", b"hello").unwrap();
        assert_eq!(open_x(&k, &n, b"aad", &ct).unwrap(), b"hello");
        assert_eq!(open_x(&k, &[8u8; 24], b"aad", &ct), Err(AeadError));
        assert_eq!(open_x(&k, &n, b"aaD", &ct), Err(AeadError));
        assert_eq!(open_x(&[1u8; 32], &n, b"aad", &ct), Err(AeadError));
    }

    #[test]
    fn xchacha_known_answer() {
        // draft-irtf-cfrg-xchacha-03 §A.3.1.
        let key: [u8; 32] = core::array::from_fn(|i| 0x80 + i as u8);
        let nonce: [u8; 24] = core::array::from_fn(|i| 0x40 + i as u8);
        let aad = [
            0x50, 0x51, 0x52, 0x53, 0xc0, 0xc1, 0xc2, 0xc3, 0xc4, 0xc5, 0xc6, 0xc7,
        ];
        let pt = b"Ladies and Gentlemen of the class of '99: If I could offer you only one tip for the future, sunscreen would be it.";
        let ct = seal_x(&key, &nonce, &aad, pt).unwrap();
        assert_eq!(
            crate::hash::hex(&ct[ct.len() - 16..]),
            "c0875924c1c7987947deafd8780acf49"
        );
    }

    #[test]
    fn round_trip_and_tamper() {
        let k = [7u8; 32];
        let ct = seal(&k, 1, b"aad", b"hello").unwrap();
        assert_eq!(open(&k, 1, b"aad", &ct).unwrap(), b"hello");
        assert_eq!(open(&k, 2, b"aad", &ct), Err(AeadError));
        assert_eq!(open(&k, 1, b"aaD", &ct), Err(AeadError));
        let mut bad = ct.clone();
        bad[0] ^= 1;
        assert_eq!(open(&k, 1, b"aad", &bad), Err(AeadError));
        assert_eq!(open(&[8u8; 32], 1, b"aad", &ct), Err(AeadError));
    }

    #[test]
    fn rfc8439_vector() {
        // RFC 8439 §2.8.2.
        let key: [u8; 32] = core::array::from_fn(|i| 0x80 + i as u8);
        let nonce_bytes = [
            0x07, 0x00, 0x00, 0x00, 0x40, 0x41, 0x42, 0x43, 0x44, 0x45, 0x46, 0x47,
        ];
        let aad = [
            0x50, 0x51, 0x52, 0x53, 0xc0, 0xc1, 0xc2, 0xc3, 0xc4, 0xc5, 0xc6, 0xc7,
        ];
        let pt = b"Ladies and Gentlemen of the class of '99: If I could offer you only one tip for the future, sunscreen would be it.";
        let cipher = ChaCha20Poly1305::new(&Key::from(key));
        let ct = cipher
            .encrypt(&Nonce::from(nonce_bytes), Payload { msg: pt, aad: &aad })
            .unwrap();
        // The tag is the last 16 bytes.
        assert_eq!(
            crate::hash::hex(&ct[ct.len() - 16..]),
            "1ae10b594f09e26a7e902ecbd0600691"
        );
    }
}
