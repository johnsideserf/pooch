//! Chunks: cutting, sealing, hashing, opening.
//!
//! A chunk is sealed with ChaCha20-Poly1305 under the file's own random
//! key, its index as the nonce counter, and its position, the chunk count
//! and the file size as associated data
//! ([`pooch_wire::file::chunk_aad`]). A key seals exactly one file, once,
//! so a nonce is never used twice.

use pooch_crypto::{Hash, aead, hash_blake3};
use pooch_wire::file::{FileKey, Manifest, PAGE_HASHES, chunk_aad};

use crate::FilesError;

/// A fresh random file key.
pub fn new_key() -> Result<FileKey, FilesError> {
    pooch_crypto::random_bytes::<32>()
        .map(FileKey)
        .map_err(|_| FilesError::NoRandomness)
}

/// Seals chunk `index` of a file of `size` bytes.
pub fn seal_chunk(
    key: &FileKey,
    index: u64,
    size: u64,
    plain: &[u8],
) -> Result<Vec<u8>, FilesError> {
    let aad = chunk_aad(index, Manifest::chunks_for(size), size);
    aead::seal(&key.0, index, &aad, plain).map_err(|_| FilesError::Damaged)
}

/// Opens chunk `index` of a file of `size` bytes. Fails for a chunk that
/// was changed, or belongs at another position or to another file.
pub fn open_chunk(
    key: &FileKey,
    index: u64,
    size: u64,
    sealed: &[u8],
) -> Result<Vec<u8>, FilesError> {
    let aad = chunk_aad(index, Manifest::chunks_for(size), size);
    aead::open(&key.0, index, &aad, sealed).map_err(|_| FilesError::Damaged)
}

/// The hash a sealed chunk is named by.
pub fn chunk_hash(sealed: &[u8]) -> Hash {
    hash_blake3(sealed)
}

/// Builds the manifest for a file of `size` bytes from its chunk hashes,
/// concatenated in order.
pub fn manifest_of(size: u64, hashes: &[u8]) -> Manifest {
    Manifest {
        size,
        pages: hashes.chunks(PAGE_HASHES * 32).map(hash_blake3).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pooch_wire::file::CHUNK;

    fn sealed_file(key: &FileKey, plain: &[u8]) -> Vec<Vec<u8>> {
        plain
            .chunks(CHUNK)
            .enumerate()
            .map(|(i, c)| seal_chunk(key, i as u64, plain.len() as u64, c).unwrap())
            .collect()
    }

    #[test]
    fn a_tampered_chunk_is_refused() {
        let key = new_key().unwrap();
        let mut c = sealed_file(&key, &[7; 100]);
        assert_eq!(open_chunk(&key, 0, 100, &c[0]).unwrap(), [7; 100]);
        c[0][50] ^= 1;
        assert_eq!(open_chunk(&key, 0, 100, &c[0]), Err(FilesError::Damaged));
    }

    #[test]
    fn a_reordered_chunk_is_refused() {
        let key = new_key().unwrap();
        let size = CHUNK as u64 * 2;
        let c = sealed_file(&key, &vec![7; CHUNK * 2]);
        assert!(open_chunk(&key, 0, size, &c[0]).is_ok());
        assert_eq!(open_chunk(&key, 0, size, &c[1]), Err(FilesError::Damaged));
        assert_eq!(open_chunk(&key, 1, size, &c[0]), Err(FilesError::Damaged));
    }

    #[test]
    fn a_truncated_file_is_refused() {
        let key = new_key().unwrap();
        let c = sealed_file(&key, &vec![7; CHUNK * 3]);
        // The first two chunks, passed off as the whole file.
        let short = CHUNK as u64 * 2;
        assert_eq!(open_chunk(&key, 0, short, &c[0]), Err(FilesError::Damaged));
        assert_eq!(open_chunk(&key, 1, short, &c[1]), Err(FilesError::Damaged));
        // A chunk cut short.
        assert_eq!(
            open_chunk(&key, 2, CHUNK as u64 * 3, &c[2][..100]),
            Err(FilesError::Damaged)
        );
    }

    #[test]
    fn a_chunk_swapped_in_from_another_file_is_refused() {
        let (a, b) = (new_key().unwrap(), new_key().unwrap());
        let ca = sealed_file(&a, &[7; 100]);
        let cb = sealed_file(&b, &[7; 100]);
        assert_ne!(ca, cb);
        assert_eq!(open_chunk(&a, 0, 100, &cb[0]), Err(FilesError::Damaged));
    }
}
