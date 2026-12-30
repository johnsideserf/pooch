//! Small strict helpers over `minicbor` for Pooch's deterministic CBOR
//! (RFC 8949 §4.2).
//!
//! The rules every Pooch structure follows:
//!
//! - definite lengths only (the decoder refuses indefinite ones);
//! - integers in their shortest form (enforced by re-encoding, see
//!   [`decode_canonical`]);
//! - entries are maps with small unsigned keys written in ascending order;
//!   bodies are fixed-order arrays;
//! - set-like lists are sorted ascending with no duplicates.
//!
//! The decoder's last step re-encodes the decoded value and compares bytes,
//! so any input that is valid CBOR but not *the* canonical encoding is
//! rejected. That is how "reject any non-deterministic encoding"
//! (protocol-outline §16) is enforced without hand-checking every header.
//!
//! The helpers are public so that other layers (the sync messages in
//! `pooch-sync`) follow exactly the same rules.

use core::convert::Infallible;

use minicbor::data::Type;
use minicbor::{Decoder, Encoder};
use pooch_crypto::{Hash, PublicKey};

use crate::WireError;

/// Encoder writing into a `Vec`. Writes to a `Vec` cannot fail, so the
/// methods return `&mut Self` instead of a `Result`.
pub struct Enc {
    inner: Encoder<Vec<u8>>,
}

fn infallible<T>(r: Result<T, minicbor::encode::Error<Infallible>>) {
    // The only error source is the writer, and `Vec` writes are infallible.
    debug_assert!(r.is_ok(), "encoding into a Vec cannot fail");
}

impl Default for Enc {
    fn default() -> Self {
        Enc::new()
    }
}

impl Enc {
    /// An empty encoder.
    pub fn new() -> Enc {
        Enc {
            inner: Encoder::new(Vec::new()),
        }
    }

    /// The bytes written so far.
    pub fn into_bytes(self) -> Vec<u8> {
        self.inner.into_writer()
    }

    /// A definite-length array header.
    pub fn array(&mut self, len: u64) -> &mut Self {
        infallible(self.inner.array(len));
        self
    }

    /// A definite-length map header.
    pub fn map(&mut self, len: u64) -> &mut Self {
        infallible(self.inner.map(len));
        self
    }

    /// An unsigned integer, in its shortest form.
    pub fn u64(&mut self, x: u64) -> &mut Self {
        infallible(self.inner.u64(x));
        self
    }

    /// A boolean.
    pub fn bool(&mut self, x: bool) -> &mut Self {
        infallible(self.inner.bool(x));
        self
    }

    /// `null`.
    pub fn null(&mut self) -> &mut Self {
        infallible(self.inner.null());
        self
    }

    /// A byte string.
    pub fn bytes(&mut self, x: &[u8]) -> &mut Self {
        infallible(self.inner.bytes(x));
        self
    }

    /// A text string.
    pub fn str(&mut self, x: &str) -> &mut Self {
        infallible(self.inner.str(x));
        self
    }

    /// A hash, as a 32-byte byte string.
    pub fn hash(&mut self, h: &Hash) -> &mut Self {
        self.bytes(h.as_bytes())
    }

    /// A public key, as a 32-byte byte string.
    pub fn key(&mut self, k: &PublicKey) -> &mut Self {
        self.bytes(k.as_bytes())
    }

    /// `None` is written as CBOR `null`.
    pub fn opt<T>(&mut self, x: &Option<T>, f: impl FnOnce(&mut Self, &T)) -> &mut Self {
        match x {
            Some(v) => f(self, v),
            None => {
                self.null();
            }
        }
        self
    }

    /// A list, written in the given order.
    pub fn list<T>(&mut self, xs: &[T], mut f: impl FnMut(&mut Self, &T)) -> &mut Self {
        self.array(xs.len() as u64);
        for x in xs {
            f(self, x);
        }
        self
    }

    /// A list of hashes treated as a set: written sorted, without duplicates.
    pub fn hash_set(&mut self, xs: &[Hash]) -> &mut Self {
        let mut v = xs.to_vec();
        v.sort();
        v.dedup();
        self.list(&v, |e, h| {
            e.hash(h);
        })
    }
}

/// Strict decoder over a byte slice.
pub struct Dec<'b> {
    inner: Decoder<'b>,
}

fn cbor(e: minicbor::decode::Error) -> WireError {
    WireError::Cbor(e.to_string())
}

impl<'b> Dec<'b> {
    /// A decoder positioned at the start of `bytes`.
    pub fn new(bytes: &'b [u8]) -> Dec<'b> {
        Dec {
            inner: Decoder::new(bytes),
        }
    }

    /// The current byte offset.
    pub fn position(&self) -> usize {
        self.inner.position()
    }

    /// Fails unless every input byte was consumed.
    pub fn finish(&self) -> Result<(), WireError> {
        if self.inner.position() == self.inner.input().len() {
            Ok(())
        } else {
            Err(WireError::TrailingBytes)
        }
    }

    /// A definite-length array of exactly `len` items.
    pub fn array_of(&mut self, len: u64) -> Result<(), WireError> {
        match self.inner.array().map_err(cbor)? {
            Some(n) if n == len => Ok(()),
            Some(n) => Err(WireError::Shape(format!(
                "expected array of {len}, got {n}"
            ))),
            None => Err(WireError::Indefinite),
        }
    }

    /// A definite-length array of any size; returns the size.
    pub fn array_any(&mut self) -> Result<u64, WireError> {
        self.inner
            .array()
            .map_err(cbor)?
            .ok_or(WireError::Indefinite)
    }

    /// A definite-length map; returns the number of pairs.
    pub fn map_any(&mut self) -> Result<u64, WireError> {
        self.inner.map().map_err(cbor)?.ok_or(WireError::Indefinite)
    }

    /// An unsigned integer up to 64 bits.
    pub fn u64(&mut self) -> Result<u64, WireError> {
        self.inner.u64().map_err(cbor)
    }

    /// An unsigned integer up to 32 bits.
    pub fn u32(&mut self) -> Result<u32, WireError> {
        self.inner.u32().map_err(cbor)
    }

    /// An unsigned integer up to 16 bits.
    pub fn u16(&mut self) -> Result<u16, WireError> {
        self.inner.u16().map_err(cbor)
    }

    /// An unsigned integer up to 8 bits.
    pub fn u8(&mut self) -> Result<u8, WireError> {
        self.inner.u8().map_err(cbor)
    }

    /// A boolean.
    pub fn bool(&mut self) -> Result<bool, WireError> {
        self.inner.bool().map_err(cbor)
    }

    /// A definite-length byte string, borrowed from the input.
    pub fn bytes(&mut self) -> Result<&'b [u8], WireError> {
        self.inner.bytes().map_err(cbor)
    }

    /// A definite-length text string.
    pub fn str(&mut self) -> Result<String, WireError> {
        Ok(self.inner.str().map_err(cbor)?.to_owned())
    }

    /// A 32-byte hash.
    pub fn hash(&mut self) -> Result<Hash, WireError> {
        let b = self.bytes()?;
        Hash::from_slice(b).ok_or(WireError::Shape(format!(
            "expected 32-byte hash, got {}",
            b.len()
        )))
    }

    /// A 32-byte public key.
    pub fn key(&mut self) -> Result<PublicKey, WireError> {
        let b = self.bytes()?;
        <[u8; 32]>::try_from(b)
            .map(PublicKey)
            .map_err(|_| WireError::Shape(format!("expected 32-byte key, got {}", b.len())))
    }

    /// `null` decodes to `None`, anything else through `f`.
    pub fn opt<T>(
        &mut self,
        f: impl FnOnce(&mut Self) -> Result<T, WireError>,
    ) -> Result<Option<T>, WireError> {
        if self.inner.datatype().map_err(cbor)? == Type::Null {
            self.inner.null().map_err(cbor)?;
            Ok(None)
        } else {
            f(self).map(Some)
        }
    }

    /// A definite-length list, each item decoded by `f`.
    pub fn list<T>(
        &mut self,
        mut f: impl FnMut(&mut Self) -> Result<T, WireError>,
    ) -> Result<Vec<T>, WireError> {
        let n = self.array_any()?;
        // Guard against huge declared lengths before allocating.
        let cap = usize::try_from(n).unwrap_or(usize::MAX).min(1024);
        let mut out = Vec::with_capacity(cap);
        for _ in 0..n {
            out.push(f(self)?);
        }
        Ok(out)
    }

    /// A set of hashes: must be strictly ascending (sorted, no duplicates).
    pub fn hash_set(&mut self) -> Result<Vec<Hash>, WireError> {
        let v = self.list(|d| d.hash())?;
        if v.windows(2).all(|w| w[0] < w[1]) {
            Ok(v)
        } else {
            Err(WireError::UnsortedSet)
        }
    }
}

/// Decodes with `decode`, then insists that re-encoding with `encode` gives
/// back exactly the input bytes. This rejects every non-canonical form that
/// the structural decoder would otherwise accept (long-form integers,
/// unsorted sets, and so on).
pub fn decode_canonical<T>(
    bytes: &[u8],
    decode: impl FnOnce(&mut Dec<'_>) -> Result<T, WireError>,
    encode: impl FnOnce(&T) -> Vec<u8>,
) -> Result<T, WireError> {
    let mut d = Dec::new(bytes);
    let value = decode(&mut d)?;
    d.finish()?;
    if encode(&value) == bytes {
        Ok(value)
    } else {
        Err(WireError::NonCanonical)
    }
}
