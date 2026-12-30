//! **Experiment:** direct messages through a sealed mailbox, beside the
//! ones in [`crate::channels`]. Text between two people. No app uses it.
//!
//! **In plain words.** Your app signs a message, seals it once for each
//! device of the other person, and hands the envelopes to the server. The
//! server keeps an envelope until that device has it, and then wipes it. It
//! writes down for which device something waits and on which day it came,
//! and nothing else: not from whom, not in which order. Nobody else in the
//! community gets anything at all, because nothing of this is in the logs
//! that everybody has.
//!
//! ```text
//! app                         server                       other device
//! Collect            ->                                    (after signing in)
//!                    <-  Hello { runs }
//! Drop { to, envelope } ->
//!                    <-  Dropped { id, run, n }
//!                            Mail { id, at, envelope }  ->
//!                                                       <- Got { ids }
//! ```
//!
//! ## What is sealed
//!
//! An envelope is an HPKE ciphertext (RFC 9180, X-Wing) to the key package
//! of one device, padded so that there are only five sizes ([`SIZES`]). In
//! it is a [`letter::Letter`], signed by the device that wrote it, which
//! names both people. HPKE says nothing about who sealed something; the
//! signature does.
//!
//! ## What the server knows
//!
//! - **On disk** (`shelf.rs`): per device, the envelopes that wait, the day
//!   each came, and between which two removals of people or devices.
//! - **In memory**: who handed over how much lately (`desk.rs`), as for
//!   everything else. A server that was changed to watch sees who hands
//!   over what for whom. That can't be helped here.
//! - **Copies for your own other devices** never reach the disk. Two
//!   envelopes that wait side by side, one for you and one for the other
//!   person, would give the pair away. If the server is restarted they are
//!   gone, and your app, which keeps them until they are fetched, hands them
//!   over again.
//!
//! ## What makes it reliable
//!
//! - The server confirms an envelope once it is on disk, and wipes it once
//!   the device says that it has it on its own.
//! - The app keeps a message until it is confirmed for every device.
//!   Handing over twice is harmless: devices know a message by its hash.
//! - Each confirmation names the run of the server and counts up in it. A
//!   server that was put back from a backup can't name that run, or has a
//!   lower count for it, and the apps hand over again what it lost
//!   ([`letter::Runs`]).
//! - `at`: the state of the community in which the envelope came. A message
//!   counts if its device was its author's then, so one that was written
//!   before somebody lost a device or was banned still arrives.

pub(crate) mod bag;
pub(crate) mod desk;
pub mod letter;
pub(crate) mod shelf;
#[cfg(test)]
mod tests;

pub use bag::{Private, PrivateState, PrivateView, Shown, Unsent};
pub use desk::MailLimits;

use pooch_crypto::PublicKey;
use pooch_wire::codec::{Dec, Enc, decode_canonical};
use pooch_wire::{EntryId, Hash, WireError};

use letter::Runs;

/// Channel byte for these frames. A server or app that doesn't know it
/// ignores them.
pub const CH_MAIL: u8 = 3;

/// The sizes an envelope can have.
pub const SIZES: [usize; 5] = [2048, 4096, 8192, 16384, 28672];

/// Days that something waits for a device.
pub const KEEP_DAYS: u32 = 90;

/// The most IDs in one message.
pub(crate) const MAX_IDS: usize = 256;

/// An envelope's ID: its hash.
pub type EnvelopeId = Hash;

/// Why the server doesn't take an envelope.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotTaken {
    /// That isn't a member's device, or not any more.
    Gone,
    /// Too much waits for that device already. Try again later.
    Full,
    /// This person has handed over as much as anybody may at once.
    Slow,
}

/// A frame on [`CH_MAIL`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MailMsg {
    /// Server → app: there is a mailbox here, and what it remembers.
    Hello {
        /// Its runs.
        runs: Runs,
    },
    /// App → server: I'm here. Send me what waits, and from now on what
    /// comes.
    Collect,
    /// App → server: for this device.
    Drop {
        /// The device.
        to: PublicKey,
        /// The envelope.
        envelope: Vec<u8>,
    },
    /// Server → app: I have it.
    Dropped {
        /// Which.
        id: EnvelopeId,
        /// The run it was taken in.
        run: [u8; 16],
        /// How many had been taken for keeping by then. 0 for one of your
        /// own devices: those aren't written down.
        n: u64,
    },
    /// Server → app: I don't take it.
    NotTaken {
        /// Which.
        id: EnvelopeId,
        /// Why.
        why: NotTaken,
    },
    /// Server → device.
    Mail {
        /// Which.
        id: EnvelopeId,
        /// Heads of the membership log when it came, or later, but before
        /// anybody was removed.
        at: Vec<EntryId>,
        /// The envelope.
        envelope: Vec<u8>,
    },
    /// Device → server: these are on my disk (or worth nothing).
    Got {
        /// Which.
        ids: Vec<EnvelopeId>,
    },
    /// Server → device: so many waited too long and are gone.
    Missed {
        /// A random name for this count: it may come twice.
        tally: Hash,
        /// How many.
        count: u64,
    },
    /// Device → server: I have noted that.
    GotMissed {
        /// Which count.
        tally: Hash,
        /// How many.
        count: u64,
    },
    /// Server → app: your own other device has fetched these.
    Fetched {
        /// Which.
        ids: Vec<EnvelopeId>,
    },
}

/// The most heads in a [`MailMsg::Mail`]: with the largest envelope they
/// still fit in one frame. The server ties loose ends together long before.
pub(crate) const MAX_AT: usize = 48;

fn ids(d: &mut Dec<'_>) -> Result<Vec<Hash>, WireError> {
    let ids = d.list(|d| d.hash())?;
    if ids.len() > MAX_IDS {
        return Err(WireError::Shape("too many IDs".into()));
    }
    Ok(ids)
}

fn run(d: &mut Dec<'_>) -> Result<[u8; 16], WireError> {
    <[u8; 16]>::try_from(d.bytes()?).map_err(|_| WireError::Shape("a run has 16 bytes".into()))
}

fn envelope(d: &mut Dec<'_>) -> Result<Vec<u8>, WireError> {
    let e = d.bytes()?;
    if !SIZES.contains(&e.len()) {
        return Err(WireError::Shape("no envelope has that size".into()));
    }
    Ok(e.to_vec())
}

impl MailMsg {
    /// The frame, channel byte included.
    pub fn to_frame(&self) -> Vec<u8> {
        let mut f = vec![CH_MAIL];
        f.extend_from_slice(&self.encode());
        f
    }

    /// Encodes.
    pub fn encode(&self) -> Vec<u8> {
        let mut e = Enc::new();
        let list = |e: &mut Enc, ids: &[Hash]| {
            e.list(ids, |e, h| {
                e.hash(h);
            });
        };
        match self {
            MailMsg::Hello { runs } => {
                e.array(2).u64(0);
                e.list(&runs.0, |e, (run, last)| {
                    e.array(2).bytes(run).u64(*last);
                });
            }
            MailMsg::Collect => {
                e.array(1).u64(1);
            }
            MailMsg::Drop { to, envelope } => {
                e.array(3).u64(2).key(to).bytes(envelope);
            }
            MailMsg::Dropped { id, run, n } => {
                e.array(4).u64(3).hash(id).bytes(run).u64(*n);
            }
            MailMsg::NotTaken { id, why } => {
                let why = match why {
                    NotTaken::Gone => 0,
                    NotTaken::Full => 1,
                    NotTaken::Slow => 2,
                };
                e.array(3).u64(4).hash(id).u64(why);
            }
            MailMsg::Mail { id, at, envelope } => {
                e.array(4).u64(5).hash(id);
                list(&mut e, at);
                e.bytes(envelope);
            }
            MailMsg::Got { ids } => {
                e.array(2).u64(6);
                list(&mut e, ids);
            }
            MailMsg::Missed { tally, count } => {
                e.array(3).u64(7).hash(tally).u64(*count);
            }
            MailMsg::GotMissed { tally, count } => {
                e.array(3).u64(8).hash(tally).u64(*count);
            }
            MailMsg::Fetched { ids } => {
                e.array(2).u64(9);
                list(&mut e, ids);
            }
        }
        e.into_bytes()
    }

    /// Decodes, strictly.
    pub fn decode(bytes: &[u8]) -> Result<MailMsg, WireError> {
        decode_canonical(
            bytes,
            |d| {
                let n = d.array_any()?;
                let tag = d.u64()?;
                let want = match tag {
                    1 => 1,
                    0 | 6 | 9 => 2,
                    2 | 4 | 7 | 8 => 3,
                    3 | 5 => 4,
                    _ => return Err(WireError::Shape(format!("unknown mail message {tag}"))),
                };
                if n != want {
                    return Err(WireError::Shape("mail message length".into()));
                }
                Ok(match tag {
                    0 => {
                        let runs = d.list(|d| {
                            d.array_of(2)?;
                            Ok((run(d)?, d.u64()?))
                        })?;
                        if runs.len() > letter::MAX_RUNS {
                            return Err(WireError::Shape("too many runs".into()));
                        }
                        MailMsg::Hello { runs: Runs(runs) }
                    }
                    1 => MailMsg::Collect,
                    2 => MailMsg::Drop {
                        to: d.key()?,
                        envelope: envelope(d)?,
                    },
                    3 => MailMsg::Dropped {
                        id: d.hash()?,
                        run: run(d)?,
                        n: d.u64()?,
                    },
                    4 => MailMsg::NotTaken {
                        id: d.hash()?,
                        why: match d.u64()? {
                            0 => NotTaken::Gone,
                            1 => NotTaken::Full,
                            2 => NotTaken::Slow,
                            _ => return Err(WireError::Shape("unknown reason".into())),
                        },
                    },
                    5 => {
                        let id = d.hash()?;
                        let at = d.list(|d| d.hash())?;
                        if at.len() > MAX_AT {
                            return Err(WireError::Shape("too many heads".into()));
                        }
                        let envelope = envelope(d)?;
                        MailMsg::Mail { id, at, envelope }
                    }
                    6 => MailMsg::Got { ids: ids(d)? },
                    7 => MailMsg::Missed {
                        tally: d.hash()?,
                        count: d.u64()?,
                    },
                    8 => MailMsg::GotMissed {
                        tally: d.hash()?,
                        count: d.u64()?,
                    },
                    _ => MailMsg::Fetched { ids: ids(d)? },
                })
            },
            |m| m.encode(),
        )
    }
}
