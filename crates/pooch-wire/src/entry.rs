//! The log entry (protocol-outline §5.2) and its deterministic encoding.
//!
//! ## Encoding
//!
//! An entry is a CBOR map with unsigned integer keys, written in ascending
//! key order:
//!
//! | key | field        | CBOR type                                         |
//! |-----|--------------|---------------------------------------------------|
//! | 0   | `v`          | uint (protocol version, 1)                        |
//! | 1   | `community`  | bstr .size 32 (zero for the community genesis)    |
//! | 2   | `log`        | bstr .size 32 (zero for the community genesis)    |
//! | 3   | `kind`       | uint                                              |
//! | 4   | `author`     | bstr .size 32 (zero for a genesis entry)          |
//! | 5   | `device`     | bstr .size 32 (the device's public key)           |
//! | 6   | `seq`        | uint                                              |
//! | 7   | `parents`    | array of bstr .size 32, strictly ascending        |
//! | 8   | `auth_heads` | array of bstr .size 32, strictly ascending        |
//! | 9   | `epoch`      | uint / null (null = plaintext body)               |
//! | 10  | `ts`         | uint (author's clock, ms; display only)           |
//! | 11  | `body`       | bstr (the kind's body, itself canonical CBOR)     |
//! | 12  | `alg`        | [sig: uint, hash: uint, aead: uint]               |
//! | 13  | `sig`        | bstr .size 64                                     |
//!
//! See `cddl/entry.cddl` for the same thing in CDDL.
//!
//! **Signed bytes.** The signature covers the canonical encoding of every
//! field except `sig`: the same map with keys 0..=12 (so its header says 13
//! pairs). Because `sig` is the last key, the signed bytes are recovered
//! from the *received* bytes by swapping the one-byte map header and cutting
//! off the `sig` pair; nothing is re-encoded for verification (§16).
//!
//! **Entry ID** = BLAKE3 of the full encoded entry, signature included.
//!
//! **Sentinels.** A genesis cannot contain its own hash, so the community
//! genesis has `community = log = author = 0`, and an identity genesis has
//! `author = 0`. [`Entry::author_identity`] resolves the sentinel.

use std::sync::Arc;

use pooch_crypto::{
    AeadAlg, AlgIds, Hash, HashAlg, PublicKey, SigAlg, Signature, SigningKey, hash_blake3,
};

use crate::codec::{Dec, Enc};
use crate::{CommunityId, EntryId, IdentityId, Kind, LogId, WireError};

/// The protocol version this build writes and accepts.
pub const PROTOCOL_VERSION: u32 = 1;

/// The most entries that one entry cites, `parents` and `auth_heads`
/// together. A hash takes 34 bytes, so without a limit an entry
/// that cites all loose ends stops fitting into a message from some 900 on.
/// This leaves most of the message to the entry itself.
pub const MAX_CITED: usize = 250;

/// Number of map pairs in a signed entry (keys 0..=13).
const SIGNED_PAIRS: u8 = 14;
/// Number of map pairs in the signed-bytes form (keys 0..=12).
const UNSIGNED_PAIRS: u8 = 13;
/// CBOR major type 5 (map) with a small length in the initial byte.
const MAP_HEADER: u8 = 0xa0;

/// An entry's fields, without the signature.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// Protocol version.
    pub v: u32,
    /// Community ID (hash of the community genesis; zero in the genesis).
    pub community: CommunityId,
    /// Which log: the community ID for the membership log, the
    /// `channel_create` entry ID for a channel, the `thread_open` entry ID
    /// for a thread. Zero in the community genesis.
    pub log: LogId,
    /// Entry kind.
    pub kind: Kind,
    /// Author identity ID (zero in a genesis entry, meaning "this entry").
    pub author: IdentityId,
    /// Signing device key. Set by [`Entry::sign`].
    pub device: PublicKey,
    /// Per-device counter. Two different entries with the same
    /// `(device, seq)` prove equivocation.
    pub seq: u64,
    /// Heads of this log the author had seen. Kept sorted.
    pub parents: Vec<EntryId>,
    /// Membership-log heads the author had seen (content logs only).
    pub auth_heads: Vec<EntryId>,
    /// MLS epoch or period key for an encrypted body; `None` for plaintext.
    pub epoch: Option<u64>,
    /// The author's clock in milliseconds. Display only: never used for
    /// ordering or authority.
    pub ts: u64,
    /// The encoded body (see [`crate::body`]).
    pub body: Vec<u8>,
    /// Algorithm IDs.
    pub alg: AlgIds,
}

/// A signed entry with its exact encoded bytes and ID.
///
/// Values of this type are only made by [`Entry::sign`] or
/// [`SignedEntry::decode`], so holding one means the encoding is canonical
/// and the signature verified against `device`. A copy shares all of it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignedEntry(Arc<Signed>);

#[derive(Debug, PartialEq, Eq)]
struct Signed {
    entry: Entry,
    sig: Signature,
    bytes: Vec<u8>,
    id: EntryId,
}

impl Entry {
    /// True for the two genesis kinds, whose `author` is the zero sentinel.
    pub fn is_genesis(&self) -> bool {
        self.kind == Kind::COMMUNITY_GENESIS || self.kind == Kind::IDENTITY_GENESIS
    }

    /// The author's identity ID, resolving the genesis sentinel: a genesis
    /// entry's identity is its own entry ID.
    pub fn author_identity(&self, own_id: EntryId) -> IdentityId {
        if self.is_genesis() {
            own_id
        } else {
            self.author
        }
    }

    /// Signs the entry with `key`. Sets `device` to the key's public key and
    /// `alg.sig` to the key's algorithm, sorts and dedups the parent lists,
    /// then encodes.
    pub fn sign(mut self, key: &SigningKey) -> SignedEntry {
        self.device = key.public();
        self.alg.sig = key.alg();
        self.parents.sort();
        self.parents.dedup();
        self.auth_heads.sort();
        self.auth_heads.dedup();

        let unsigned = self.encode_fields(UNSIGNED_PAIRS);
        let sig = key.sign(&unsigned);
        let bytes = encode_signed(&self, &sig);
        let id = hash_blake3(&bytes);
        SignedEntry(Arc::new(Signed {
            entry: self,
            sig,
            bytes,
            id,
        }))
    }

    /// The bytes the signature covers.
    pub fn signing_bytes(&self) -> Vec<u8> {
        self.encode_fields(UNSIGNED_PAIRS)
    }

    /// Writes the map header and keys 0..=12.
    fn encode_fields(&self, pairs: u8) -> Vec<u8> {
        let mut e = Enc::new();
        self.write_fields(&mut e, pairs);
        e.into_bytes()
    }

    fn write_fields(&self, e: &mut Enc, pairs: u8) {
        e.map(u64::from(pairs));
        e.u64(0).u64(u64::from(self.v));
        e.u64(1).hash(&self.community);
        e.u64(2).hash(&self.log);
        e.u64(3).u64(u64::from(self.kind.0));
        e.u64(4).hash(&self.author);
        e.u64(5).key(&self.device);
        e.u64(6).u64(self.seq);
        e.u64(7).hash_set(&self.parents);
        e.u64(8).hash_set(&self.auth_heads);
        e.u64(9).opt(&self.epoch, |e, x| {
            e.u64(*x);
        });
        e.u64(10).u64(self.ts);
        e.u64(11).bytes(&self.body);
        e.u64(12).array(3);
        e.u64(u64::from(self.alg.sig.id()));
        e.u64(u64::from(self.alg.hash.id()));
        e.u64(u64::from(self.alg.aead.id()));
    }
}

fn encode_signed(entry: &Entry, sig: &Signature) -> Vec<u8> {
    let mut e = Enc::new();
    entry.write_fields(&mut e, SIGNED_PAIRS);
    e.u64(13).bytes(&sig.0);
    e.into_bytes()
}

impl SignedEntry {
    /// Decodes received bytes, rejecting anything that is not the canonical
    /// encoding, then verifies the signature over the received bytes.
    ///
    /// This is validation step 1 (§5.3): signature and algorithm IDs.
    pub fn decode(bytes: &[u8]) -> Result<SignedEntry, WireError> {
        let (entry, sig, sig_key_at) = decode_fields(bytes)?;

        // Canonical form: re-encoding must reproduce the input exactly.
        if encode_signed(&entry, &sig) != bytes {
            return Err(WireError::NonCanonical);
        }

        // Signed bytes, cut from the received bytes: the 13-pair header
        // followed by everything up to (not including) the `sig` key.
        let mut signed = Vec::with_capacity(sig_key_at);
        signed.push(MAP_HEADER | UNSIGNED_PAIRS);
        signed.extend_from_slice(&bytes[1..sig_key_at]);
        entry
            .device
            .verify(entry.alg.sig, &signed, &sig)
            .map_err(WireError::Signature)?;

        Ok(SignedEntry(Arc::new(Signed {
            id: hash_blake3(bytes),
            bytes: bytes.to_vec(),
            entry,
            sig,
        })))
    }

    /// The entry fields.
    pub fn entry(&self) -> &Entry {
        &self.0.entry
    }

    /// The entry ID (BLAKE3 of [`SignedEntry::bytes`]).
    pub fn id(&self) -> EntryId {
        self.0.id
    }

    /// The exact encoded bytes.
    pub fn bytes(&self) -> &[u8] {
        &self.0.bytes
    }

    /// The signature.
    pub fn sig(&self) -> &Signature {
        &self.0.sig
    }

    /// The author's identity ID (see [`Entry::author_identity`]).
    pub fn author_identity(&self) -> IdentityId {
        self.0.entry.author_identity(self.0.id)
    }
}

/// Structural decode. Returns the fields, the signature, and the byte
/// offset where the `sig` key starts.
fn decode_fields(bytes: &[u8]) -> Result<(Entry, Signature, usize), WireError> {
    let mut d = Dec::new(bytes);
    if d.map_any()? != u64::from(SIGNED_PAIRS) {
        return Err(WireError::Shape("entry must be a map of 14 fields".into()));
    }
    let key = |d: &mut Dec<'_>, want: u64| -> Result<(), WireError> {
        let k = d.u64()?;
        if k == want {
            Ok(())
        } else {
            Err(WireError::Shape(format!(
                "expected field key {want}, got {k}"
            )))
        }
    };

    key(&mut d, 0)?;
    let v = d.u32()?;
    if v != PROTOCOL_VERSION {
        return Err(WireError::UnsupportedVersion(v));
    }
    key(&mut d, 1)?;
    let community = d.hash()?;
    key(&mut d, 2)?;
    let log = d.hash()?;
    key(&mut d, 3)?;
    let kind = Kind(d.u32()?);
    key(&mut d, 4)?;
    let author = d.hash()?;
    key(&mut d, 5)?;
    let device = d.key()?;
    key(&mut d, 6)?;
    let seq = d.u64()?;
    key(&mut d, 7)?;
    let parents = d.hash_set()?;
    key(&mut d, 8)?;
    let auth_heads = d.hash_set()?;
    let cited = parents.len() + auth_heads.len();
    if cited > MAX_CITED {
        return Err(WireError::Shape(format!(
            "it cites {cited} entries, and {MAX_CITED} is the most"
        )));
    }
    key(&mut d, 9)?;
    let epoch = d.opt(|d| d.u64())?;
    key(&mut d, 10)?;
    let ts = d.u64()?;
    key(&mut d, 11)?;
    let body = d.bytes()?.to_vec();
    key(&mut d, 12)?;
    d.array_of(3)?;
    let sig_id = d.u16()?;
    let hash_id = d.u16()?;
    let aead_id = d.u16()?;
    let alg = AlgIds {
        sig: SigAlg::from_id(sig_id).ok_or(WireError::UnknownAlg("sig", sig_id))?,
        hash: HashAlg::from_id(hash_id).ok_or(WireError::UnknownAlg("hash", hash_id))?,
        aead: AeadAlg::from_id(aead_id).ok_or(WireError::UnknownAlg("aead", aead_id))?,
    };
    let sig_key_at = d.position();
    key(&mut d, 13)?;
    let sig_bytes = d.bytes()?;
    let sig = <[u8; 64]>::try_from(sig_bytes)
        .map(Signature)
        .map_err(|_| WireError::Shape("signature must be 64 bytes".into()))?;
    d.finish()?;

    let entry = Entry {
        v,
        community,
        log,
        kind,
        author,
        device,
        seq,
        parents,
        auth_heads,
        epoch,
        ts,
        body,
        alg,
    };
    Ok((entry, sig, sig_key_at))
}

/// A convenient starting point for building entries in code and tests.
impl Default for Entry {
    fn default() -> Self {
        Entry {
            v: PROTOCOL_VERSION,
            community: Hash::ZERO,
            log: Hash::ZERO,
            kind: Kind::MESSAGE,
            author: Hash::ZERO,
            device: PublicKey([0; 32]),
            seq: 0,
            parents: Vec::new(),
            auth_heads: Vec::new(),
            epoch: None,
            ts: 0,
            body: Vec::new(),
            alg: AlgIds::SPIKE1,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Entry {
        Entry {
            community: Hash([1; 32]),
            log: Hash([1; 32]),
            kind: Kind::MEMBER_ADD,
            author: Hash([2; 32]),
            seq: 7,
            parents: vec![Hash([9; 32]), Hash([3; 32])],
            ts: 1_766_000_000_000,
            body: vec![0x80],
            ..Entry::default()
        }
    }

    #[test]
    fn sign_then_decode_round_trips() {
        let key = SigningKey::from_seed([5; 32]);
        let signed = sample().sign(&key);
        let back = SignedEntry::decode(signed.bytes()).unwrap();
        assert_eq!(back, signed);
        assert_eq!(back.entry().device, key.public());
        // Parents are sorted on signing.
        assert_eq!(back.entry().parents, vec![Hash([3; 32]), Hash([9; 32])]);
    }

    #[test]
    fn entry_id_is_blake3_of_bytes() {
        let signed = sample().sign(&SigningKey::from_seed([5; 32]));
        assert_eq!(signed.id(), hash_blake3(signed.bytes()));
    }

    #[test]
    fn signature_covers_unsigned_encoding() {
        let key = SigningKey::from_seed([5; 32]);
        let signed = sample().sign(&key);
        let msg = signed.entry().signing_bytes();
        assert_eq!(msg[0], 0xad);
        assert!(
            key.public()
                .verify(SigAlg::Ed25519, &msg, signed.sig())
                .is_ok()
        );
    }

    #[test]
    fn any_flipped_bit_is_rejected() {
        let signed = sample().sign(&SigningKey::from_seed([5; 32]));
        let bytes = signed.bytes();
        for i in 0..bytes.len() {
            let mut bad = bytes.to_vec();
            bad[i] ^= 0x01;
            assert!(
                SignedEntry::decode(&bad).is_err(),
                "flip at byte {i} accepted"
            );
        }
    }

    #[test]
    fn trailing_bytes_are_rejected() {
        let signed = sample().sign(&SigningKey::from_seed([5; 32]));
        let mut bad = signed.bytes().to_vec();
        bad.push(0);
        assert_eq!(SignedEntry::decode(&bad), Err(WireError::TrailingBytes));
    }

    #[test]
    fn non_minimal_integer_is_rejected() {
        // Re-encode `v` (key 0, value 1) in a two-byte form: 0x18 0x01.
        let signed = sample().sign(&SigningKey::from_seed([5; 32]));
        let bytes = signed.bytes();
        assert_eq!(&bytes[..3], &[0xae, 0x00, 0x01]);
        let mut bad = vec![0xae, 0x00, 0x18, 0x01];
        bad.extend_from_slice(&bytes[3..]);
        assert_eq!(SignedEntry::decode(&bad), Err(WireError::NonCanonical));
    }

    #[test]
    fn unknown_version_is_rejected() {
        let mut e = sample();
        e.v = 2;
        let signed = e.sign(&SigningKey::from_seed([5; 32]));
        assert_eq!(
            SignedEntry::decode(signed.bytes()),
            Err(WireError::UnsupportedVersion(2))
        );
    }

    #[test]
    fn genesis_author_sentinel() {
        let e = Entry {
            kind: Kind::IDENTITY_GENESIS,
            ..sample()
        };
        let id = Hash([4; 32]);
        assert_eq!(e.author_identity(id), id);
        assert_eq!(sample().author_identity(id), Hash([2; 32]));
    }
}
