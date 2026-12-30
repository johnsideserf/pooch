//! # pooch-pairing
//!
//! Adding a device to an identity (protocol-outline §4.2, threat-model
//! §6.13): the old device shows a QR code or a short code, the new device
//! scans or types it, both run a **PAKE** over the community relay, both
//! screens show the same emoji, and the old device then signs
//! `device_add` in every community it belongs to.
//!
//! ## Why a PAKE, and why SPAKE2
//!
//! A short code that a person can type holds little entropy (32 bits for
//! the password part here). Using it as a plain key would let anyone who
//! records the exchange try all 2^32 values offline. A PAKE (password-
//! authenticated key exchange) turns it into a strong shared key with no
//! offline attack: an attacker gets **one guess per run**, and the old
//! device ends the run after any failure, so a guess succeeds with
//! probability 2^-32.
//!
//! We use **SPAKE2** (`spake2` 0.4.0, RustCrypto PAKEs, Ed25519 group,
//! pinned exactly):
//!
//! - it is balanced (both sides know the same code), which is the device
//!   add case; augmented PAKEs (OPAQUE) solve a different problem (a server
//!   storing a password verifier);
//! - it is small and widely deployed (Magic Wormhole uses it);
//! - CPace is the CFRG's recommended balanced PAKE, but there is no stable,
//!   maintained Rust crate for it today.
//!
//! The `spake2` crate has not had an independent audit; that is noted as a
//! known gap in `docs/poc/spike-3.md`.
//!
//! ## The run
//!
//! ```text
//! new device (B)                              old device (A)
//!   msg1 = [1, spake_b]           ─────────▶
//!                                 ◀─────────  msg2 = [spake_a, confirm_a]
//!   check confirm_a (wrong code = refused)
//!   msg3 = [confirm_b, seal(hello)] ────────▶  check confirm_b, open hello
//!                       both show the same emoji; the person confirms
//!                                 ◀─────────  seal(...)   then any number
//!   seal(...)                     ─────────▶              of sealed messages
//! ```
//!
//! After `msg3`, both sides [`OldDevice::seal`] / [`NewDevice::open`] (and
//! back) with one key per direction and a message counter as the nonce,
//! so a replayed or reordered message fails. `pooch-core` uses this for
//! the offer (which communities), the new device's per-community keys,
//! and the bundle (how to reach each community).
//!
//! `K` is the SPAKE2 output. Everything after is derived with BLAKE3
//! `derive_key` from `K` and the transcript hash `T = H(context, msg1,
//! spake_a)`: separate confirmation keys for each side, one AEAD key per
//! direction, and the emoji. Because `T` covers both SPAKE messages,
//! changing either in transit makes the confirmations fail (the tampered
//! transcript test).
//!
//! The emoji (6 out of 64, 36 bits, [`sas`]) are a second check on top of
//! the key confirmation: they catch someone who saw the code (say over a
//! shoulder) and raced the real new device.
//!
//! This crate is sans-IO: it turns bytes into bytes. `pooch-core` carries
//! them over an ephemeral Iroh endpoint on the community relay, and
//! defines what `hello` and `bundle` contain.

mod code;
pub mod sas;

use core::fmt;

use pooch_crypto::{Mac, aead, derive_key, hash_blake3, mac};
use pooch_wire::WireError;
use pooch_wire::codec::{Dec, Enc, decode_canonical};
use spake2::{Ed25519Group, Identity, Password, Spake2};

pub use code::{CodeError, PairingCode, QR_PREFIX, QrPayload, ShortCode};

/// Why pairing failed. [`fmt::Display`] is for people.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PairError {
    /// The other side used a different code, or someone interfered. The
    /// run is over; start again with a new code.
    CodeMismatch,
    /// A message was malformed.
    Malformed(String),
    /// A step happened out of order.
    OutOfOrder,
    /// The person said the emoji did not match.
    EmojiMismatch,
    /// The OS gave no randomness.
    Random,
}

impl fmt::Display for PairError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PairError::CodeMismatch => f.write_str(
                "The code didn't match, so nothing was shared. Each code works once, so trying again needs a new code.",
            ),
            PairError::Malformed(_) => f.write_str(
                "The other device sent something Pooch couldn't read. Make sure both devices run the same version of Pooch, then start again.",
            ),
            PairError::OutOfOrder => f.write_str(
                "The devices got out of step. Start again with a new code.",
            ),
            PairError::EmojiMismatch => f.write_str(
                "The pictures didn't match, so the new device was not added. Start again; if it happens twice, someone may be interfering.",
            ),
            PairError::Random => {
                f.write_str("This computer could not produce random numbers. Restart and try again.")
            }
        }
    }
}

impl std::error::Error for PairError {}

impl From<WireError> for PairError {
    fn from(e: WireError) -> Self {
        PairError::Malformed(e.to_string())
    }
}

/// Keys both sides derive once SPAKE2 is done.
struct Keys {
    confirm_a: [u8; 32],
    confirm_b: [u8; 32],
    a_to_b: [u8; 32],
    b_to_a: [u8; 32],
    sas: [u8; 32],
}

impl Keys {
    fn derive(k: &[u8], transcript: &[u8; 32]) -> Keys {
        let mut ikm = Vec::with_capacity(k.len() + 32);
        ikm.extend_from_slice(k);
        ikm.extend_from_slice(transcript);
        Keys {
            confirm_a: derive_key("pooch pairing confirm old v1", &ikm),
            confirm_b: derive_key("pooch pairing confirm new v1", &ikm),
            a_to_b: derive_key("pooch pairing old to new v1", &ikm),
            b_to_a: derive_key("pooch pairing new to old v1", &ikm),
            sas: derive_key("pooch pairing emoji v1", &ikm),
        }
    }
}

fn identities(context: &[u8; 32]) -> (Identity, Identity) {
    let mut a = b"pooch device-add old v1:".to_vec();
    a.extend_from_slice(context);
    let mut b = b"pooch device-add new v1:".to_vec();
    b.extend_from_slice(context);
    (Identity::new(&a), Identity::new(&b))
}

fn transcript(context: &[u8; 32], msg1: &[u8], spake_a: &[u8]) -> [u8; 32] {
    let mut e = Enc::new();
    e.array(4)
        .str("pooch pairing transcript v1")
        .bytes(context)
        .bytes(msg1)
        .bytes(spake_a);
    hash_blake3(&e.into_bytes()).0
}

fn mac_bytes(d: &mut Dec<'_>) -> Result<Mac, WireError> {
    <[u8; 32]>::try_from(d.bytes()?)
        .map(Mac)
        .map_err(|_| WireError::Shape("confirmation must be 32 bytes".into()))
}

/// The old device's side.
pub struct OldDevice {
    secret: Vec<u8>,
    context: [u8; 32],
    keys: Option<Keys>,
    transcript: [u8; 32],
    confirmed: bool,
    burned: bool,
    sent: u64,
    received: u64,
}

impl OldDevice {
    /// Starts a run for `code` (which this device made).
    pub fn new(code: &PairingCode) -> OldDevice {
        OldDevice {
            secret: code.password().to_vec(),
            context: code.context(),
            keys: None,
            transcript: [0; 32],
            confirmed: false,
            burned: false,
            sent: 0,
            received: 0,
        }
    }

    fn burn<T>(&mut self, e: PairError) -> Result<T, PairError> {
        self.burned = true;
        self.keys = None;
        Err(e)
    }

    /// Handles `msg1` from the new device; returns `msg2`.
    pub fn on_msg1(&mut self, msg1: &[u8]) -> Result<Vec<u8>, PairError> {
        if self.burned || self.keys.is_some() {
            return self.burn(PairError::OutOfOrder);
        }
        let spake_b = match decode_canonical(
            msg1,
            |d| {
                d.array_of(2)?;
                if d.u64()? != 1 {
                    return Err(WireError::Shape("pairing version".into()));
                }
                Ok(d.bytes()?.to_vec())
            },
            |b: &Vec<u8>| {
                let mut e = Enc::new();
                e.array(2).u64(1).bytes(b);
                e.into_bytes()
            },
        ) {
            Ok(b) => b,
            Err(e) => return self.burn(e.into()),
        };
        let (id_a, id_b) = identities(&self.context);
        let (state, spake_a) =
            Spake2::<Ed25519Group>::start_a(&Password::new(&self.secret), &id_a, &id_b);
        let k = match state.finish(&spake_b) {
            Ok(k) => k,
            Err(_) => return self.burn(PairError::CodeMismatch),
        };
        self.transcript = transcript(&self.context, msg1, &spake_a);
        let keys = Keys::derive(&k, &self.transcript);
        let confirm_a = mac(&keys.confirm_a, &self.transcript);
        self.keys = Some(keys);
        let mut e = Enc::new();
        e.array(2).bytes(&spake_a).bytes(&confirm_a.0);
        Ok(e.into_bytes())
    }

    /// Handles `msg3`: checks the new device's confirmation and returns
    /// the `hello` it sent. A wrong confirmation ends the run for good.
    pub fn on_msg3(&mut self, msg3: &[u8]) -> Result<Vec<u8>, PairError> {
        let Some(keys) = self
            .keys
            .as_ref()
            .filter(|_| !self.burned && !self.confirmed)
        else {
            return self.burn(PairError::OutOfOrder);
        };
        let parsed = decode_canonical(
            msg3,
            |d| {
                d.array_of(2)?;
                Ok((mac_bytes(d)?, d.bytes()?.to_vec()))
            },
            |(m, s): &(Mac, Vec<u8>)| {
                let mut e = Enc::new();
                e.array(2).bytes(&m.0).bytes(s);
                e.into_bytes()
            },
        );
        let (confirm_b, sealed) = match parsed {
            Ok(x) => x,
            Err(e) => return self.burn(e.into()),
        };
        if !pooch_crypto::verify_mac(&keys.confirm_b, &self.transcript, &confirm_b) {
            return self.burn(PairError::CodeMismatch);
        }
        match aead::open(&keys.b_to_a, 0, &self.transcript, &sealed) {
            Ok(hello) => {
                self.confirmed = true;
                Ok(hello)
            }
            Err(_) => self.burn(PairError::CodeMismatch),
        }
    }

    /// The emoji to show, once `msg1` was handled.
    pub fn sas(&self) -> Option<[sas::Emoji; sas::SAS_LEN]> {
        self.keys.as_ref().map(|k| sas::emoji(&k.sas))
    }

    /// Seals the next message for the new device. Only after
    /// [`OldDevice::on_msg3`] succeeded.
    pub fn seal(&mut self, msg: &[u8]) -> Result<Vec<u8>, PairError> {
        let Some(keys) = self
            .keys
            .as_ref()
            .filter(|_| self.confirmed && !self.burned)
        else {
            return Err(PairError::OutOfOrder);
        };
        self.sent += 1;
        aead::seal(&keys.a_to_b, self.sent, &self.transcript, msg)
            .map_err(|_| PairError::OutOfOrder)
    }

    /// Opens the next message from the new device. A failure ends the run.
    pub fn open(&mut self, ct: &[u8]) -> Result<Vec<u8>, PairError> {
        let Some(keys) = self
            .keys
            .as_ref()
            .filter(|_| self.confirmed && !self.burned)
        else {
            return Err(PairError::OutOfOrder);
        };
        self.received += 1;
        match aead::open(&keys.b_to_a, self.received, &self.transcript, ct) {
            Ok(m) => Ok(m),
            Err(_) => self.burn(PairError::CodeMismatch),
        }
    }

    /// Ends the run: no more messages either way.
    pub fn finish(&mut self) {
        self.burned = true;
        self.keys = None;
    }
}

/// The new device's side.
pub struct NewDevice {
    state: Option<Spake2<Ed25519Group>>,
    msg1: Vec<u8>,
    context: [u8; 32],
    keys: Option<Keys>,
    transcript: [u8; 32],
    sent: u64,
    received: u64,
}

impl NewDevice {
    /// Starts a run for a typed or scanned code; returns `msg1`.
    pub fn start(code: &PairingCode) -> (NewDevice, Vec<u8>) {
        let context = code.context();
        let (id_a, id_b) = identities(&context);
        let (state, spake_b) =
            Spake2::<Ed25519Group>::start_b(&Password::new(code.password()), &id_a, &id_b);
        let mut e = Enc::new();
        e.array(2).u64(1).bytes(&spake_b);
        let msg1 = e.into_bytes();
        (
            NewDevice {
                state: Some(state),
                msg1: msg1.clone(),
                context,
                keys: None,
                transcript: [0; 32],
                sent: 0,
                received: 0,
            },
            msg1,
        )
    }

    /// Handles `msg2`, then seals `hello` into `msg3`. Fails with
    /// [`PairError::CodeMismatch`] if the codes differ or `msg2` was
    /// changed in transit.
    pub fn on_msg2(&mut self, msg2: &[u8], hello: &[u8]) -> Result<Vec<u8>, PairError> {
        let state = self.state.take().ok_or(PairError::OutOfOrder)?;
        let (spake_a, confirm_a) = decode_canonical(
            msg2,
            |d| {
                d.array_of(2)?;
                Ok((d.bytes()?.to_vec(), mac_bytes(d)?))
            },
            |(s, m): &(Vec<u8>, Mac)| {
                let mut e = Enc::new();
                e.array(2).bytes(s).bytes(&m.0);
                e.into_bytes()
            },
        )?;
        let k = state
            .finish(&spake_a)
            .map_err(|_| PairError::CodeMismatch)?;
        let t = transcript(&self.context, &self.msg1, &spake_a);
        let keys = Keys::derive(&k, &t);
        if !pooch_crypto::verify_mac(&keys.confirm_a, &t, &confirm_a) {
            return Err(PairError::CodeMismatch);
        }
        let confirm_b = mac(&keys.confirm_b, &t);
        let sealed = aead::seal(&keys.b_to_a, 0, &t, hello).map_err(|_| PairError::OutOfOrder)?;
        self.transcript = t;
        self.keys = Some(keys);
        let mut e = Enc::new();
        e.array(2).bytes(&confirm_b.0).bytes(&sealed);
        Ok(e.into_bytes())
    }

    /// The emoji to show, once `msg2` checked out.
    pub fn sas(&self) -> Option<[sas::Emoji; sas::SAS_LEN]> {
        self.keys.as_ref().map(|k| sas::emoji(&k.sas))
    }

    /// Opens the next message from the old device.
    pub fn open(&mut self, ct: &[u8]) -> Result<Vec<u8>, PairError> {
        let keys = self.keys.as_ref().ok_or(PairError::OutOfOrder)?;
        self.received += 1;
        aead::open(&keys.a_to_b, self.received, &self.transcript, ct)
            .map_err(|_| PairError::CodeMismatch)
    }

    /// Seals the next message for the old device (after `msg3`, which used
    /// message number 0).
    pub fn seal(&mut self, msg: &[u8]) -> Result<Vec<u8>, PairError> {
        let keys = self.keys.as_ref().ok_or(PairError::OutOfOrder)?;
        self.sent += 1;
        aead::seal(&keys.b_to_a, self.sent, &self.transcript, msg)
            .map_err(|_| PairError::OutOfOrder)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::SocketAddrV4;

    fn short(password: [u8; 4]) -> PairingCode {
        PairingCode::Short(ShortCode {
            relay: SocketAddrV4::new([192, 0, 2, 1].into(), 4433),
            nameplate: 0x1234,
            password,
        })
    }

    #[test]
    fn happy_path_agrees_on_emoji_and_moves_data_both_ways() {
        let code = short([1, 2, 3, 4]);
        let mut old = OldDevice::new(&code);
        let (mut new, m1) = NewDevice::start(&code);
        let m2 = old.on_msg1(&m1).unwrap();
        let m3 = new.on_msg2(&m2, b"new device key").unwrap();
        assert_eq!(old.on_msg3(&m3).unwrap(), b"new device key");
        assert_eq!(old.sas().unwrap(), new.sas().unwrap());
        let offer = old.seal(b"offer").unwrap();
        assert_eq!(new.open(&offer).unwrap(), b"offer");
        let keys = new.seal(b"keys").unwrap();
        assert_eq!(old.open(&keys).unwrap(), b"keys");
        let bundle = old.seal(b"bundle").unwrap();
        // Replaying an earlier message fails: counters differ.
        assert_eq!(new.open(&offer), Err(PairError::CodeMismatch));
        let (mut new2, m1) = NewDevice::start(&code);
        assert!(new2.open(&bundle).is_err());
        drop(m1);
        old.finish();
        assert_eq!(old.seal(b"again"), Err(PairError::OutOfOrder));
    }

    #[test]
    fn wrong_code_is_refused_by_the_new_device_and_burns_the_old_one() {
        let mut old = OldDevice::new(&short([1, 2, 3, 4]));
        let (mut new, m1) = NewDevice::start(&short([1, 2, 3, 5]));
        let m2 = old.on_msg1(&m1).unwrap();
        assert_eq!(new.on_msg2(&m2, b"x"), Err(PairError::CodeMismatch));
        assert!(new.sas().is_none());
        // The old side never gets a valid msg3; anything else ends it.
        assert_eq!(
            old.on_msg3(b"\x82\x40\x40"),
            Err(PairError::Malformed(
                "unexpected structure: confirmation must be 32 bytes".into()
            ))
        );
        assert_eq!(old.on_msg1(&m1), Err(PairError::OutOfOrder));
    }

    #[test]
    fn a_new_device_with_the_wrong_code_cannot_fake_confirmation() {
        // A guesser who makes up a confirmation is refused by the old side.
        let mut old = OldDevice::new(&short([9, 9, 9, 9]));
        let (_, m1) = NewDevice::start(&short([0, 0, 0, 0]));
        old.on_msg1(&m1).unwrap();
        let mut e = Enc::new();
        e.array(2).bytes(&[0u8; 32]).bytes(b"sealed");
        assert_eq!(old.on_msg3(&e.into_bytes()), Err(PairError::CodeMismatch));
        assert!(old.seal(b"x").is_err());
    }

    #[test]
    fn a_man_in_the_middle_without_the_code_is_detected() {
        let code = short([4, 3, 2, 1]);
        let mut old = OldDevice::new(&code);
        let (mut new, m1) = NewDevice::start(&code);
        // Mallory guesses a code and runs her own SPAKE2 toward each side.
        let guess = short([0, 0, 0, 1]);
        let (mut m_new, m_m1) = NewDevice::start(&guess);
        let mut m_old = OldDevice::new(&guess);
        let m2_from_old = old.on_msg1(&m_m1).unwrap();
        let m2_to_new = m_old.on_msg1(&m1).unwrap();
        assert_eq!(new.on_msg2(&m2_to_new, b"x"), Err(PairError::CodeMismatch));
        assert_eq!(
            m_new.on_msg2(&m2_from_old, b"x"),
            Err(PairError::CodeMismatch)
        );
    }

    #[test]
    fn a_tampered_transcript_is_refused() {
        let code = short([7, 7, 7, 7]);
        // Flip a byte of the old side's SPAKE message.
        let mut old = OldDevice::new(&code);
        let (mut new, m1) = NewDevice::start(&code);
        let mut m2 = old.on_msg1(&m1).unwrap();
        m2[5] ^= 1;
        assert!(new.on_msg2(&m2, b"x").is_err());

        // Flip a byte of the new side's SPAKE message.
        let mut old = OldDevice::new(&code);
        let (mut new, mut m1) = NewDevice::start(&code);
        let last = m1.len() - 1;
        m1[last] ^= 1;
        match old.on_msg1(&m1) {
            Ok(m2) => assert_eq!(new.on_msg2(&m2, b"x"), Err(PairError::CodeMismatch)),
            Err(e) => assert_eq!(e, PairError::CodeMismatch),
        }

        // Flip a byte of the sealed hello.
        let mut old = OldDevice::new(&code);
        let (mut new, m1) = NewDevice::start(&code);
        let m2 = old.on_msg1(&m1).unwrap();
        let mut m3 = new.on_msg2(&m2, b"hello").unwrap();
        let last = m3.len() - 1;
        m3[last] ^= 1;
        assert_eq!(old.on_msg3(&m3), Err(PairError::CodeMismatch));

        // Flip a byte of a sealed message either way.
        let mut old = OldDevice::new(&code);
        let (mut new, m1) = NewDevice::start(&code);
        let m2 = old.on_msg1(&m1).unwrap();
        let m3 = new.on_msg2(&m2, b"hello").unwrap();
        old.on_msg3(&m3).unwrap();
        let mut m4 = old.seal(b"offer").unwrap();
        m4[0] ^= 1;
        assert_eq!(new.open(&m4), Err(PairError::CodeMismatch));
        let mut m5 = new.seal(b"keys").unwrap();
        m5[0] ^= 1;
        assert_eq!(old.open(&m5), Err(PairError::CodeMismatch));
        // ...and the old side is done for good.
        assert_eq!(old.seal(b"x"), Err(PairError::OutOfOrder));
    }

    #[test]
    fn same_password_different_relay_does_not_pair() {
        // The context (the code's public part) is bound into SPAKE2.
        let a = short([1, 1, 1, 1]);
        let b = PairingCode::Short(ShortCode {
            relay: SocketAddrV4::new([192, 0, 2, 2].into(), 4433),
            nameplate: 0x1234,
            password: [1, 1, 1, 1],
        });
        let mut old = OldDevice::new(&a);
        let (mut new, m1) = NewDevice::start(&b);
        let m2 = old.on_msg1(&m1).unwrap();
        assert_eq!(new.on_msg2(&m2, b"x"), Err(PairError::CodeMismatch));
    }
}
