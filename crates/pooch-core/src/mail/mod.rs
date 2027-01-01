//! Private messages through a sealed mailbox, beside the ones in
//! [`crate::channels`] that they are to replace. No app uses them yet.
//!
//! **In plain words.** Your app signs a message, seals it once for each
//! device of everybody it is for, and hands the envelopes to the server. The
//! server keeps an envelope until that device has it, and then wipes it. It
//! writes down for which device something waits, how large it is and on
//! which day it came, and how many it took in each of its runs. Not from
//! whom, and not in which order. Nobody else in the community gets anything
//! at all, because nothing of this is in the logs that everybody has.
//!
//! ```text
//! app                         server                       other device
//! Collect            ->                                    (after signing in)
//!                    <-  Hello { run }
//! Check { receipts } ->                                    (after a restart)
//!                    <-  Checked { known, lost }
//! Drop { to, envelope } ->
//!                    <-  Dropped { id, receipt }
//!                            Mail { id, way, envelope }  ->
//!                                                       <- Got { ids }
//! ```
//!
//! ## What is sealed
//!
//! An envelope is an HPKE ciphertext (RFC 9180, X-Wing) to the key package
//! of one device, padded so that there are only five sizes ([`SIZES`]). In
//! it is a [`letter::Letter`], signed by the device that wrote it, which
//! names everybody in the conversation. HPKE says nothing about who sealed
//! something; the signature does.
//!
//! ## What the server knows
//!
//! - **On disk** (`shelf.rs`): per device, the envelopes that wait and the
//!   day each came.
//! - **In memory**: who handed over how much lately (`desk.rs`), as for
//!   everything else. A server that was changed to watch sees who hands
//!   over what for whom. That can't be helped here.
//! - **Copies for your own other devices** never reach the disk. Two
//!   envelopes that wait side by side, one for you and one for the other
//!   person, would give the pair away. If the server is restarted they are
//!   gone, and your app, which keeps them until they are fetched, hands them
//!   over again.
//!
//! ## What other members can find out
//!
//! No frame says how much private mail there is. The server's receipts can
//! only be read by itself. No limit that somebody can reach depends on what
//! others do (`desk.rs`), with one exception: whoever hands over junk can
//! find out that a mailbox is full, and so when its device emptied it. The
//! limits are partly random, so that says little about how much was in it
//! before. What is left is a guess by the clock: when somebody is put out,
//! the server takes longer to sign that if thousands of envelopes wait.
//!
//! ## What makes it reliable
//!
//! - The server confirms an envelope once it is on disk, and wipes it once
//!   the device says that it has it on its own.
//! - The app keeps a message until it is confirmed for every device.
//!   Handing over twice is harmless: devices know a message by its hash.
//! - Whenever the server was started again, an app shows it the receipts it
//!   holds. One that was put back from a backup says which it doesn't know,
//!   and the app hands over again what was lost.
//!
//! ## Who wrote it, and when
//!
//! A letter names the state of the membership log that its author had, and
//! is judged by that. Only if its author or their device was put out since
//! does it matter when it came. The server can't just say so: see
//! [`pooch_log::letter`] and [`pooch_wire::posted`].

pub(crate) mod bag;
pub(crate) mod desk;
pub mod letter;
pub(crate) mod shelf;
#[cfg(test)]
mod tests;
pub(crate) mod vault;

pub use bag::{
    CantWrite, Forgotten, Page, Private, PrivateMessage, PrivateState, PrivateTalk, PrivateView,
    Shown, Unreadable, Unsent,
};
pub use desk::MailLimits;
pub use vault::PrivateTrouble;

use pooch_crypto::PublicKey;
use pooch_wire::codec::{Dec, Enc, decode_canonical};
use pooch_wire::posted::Way;
use pooch_wire::{Hash, WireError};

/// **The switch.** As long as no app shows private messages, none asks for
/// them, sends any or writes a file for them, and no server takes any.
/// Tests turn it on, and so does building with `POOCH_PRIVATE_MESSAGES` set,
/// to try it. To take it out: delete this, and everything that asks
/// [`switch::is_on`].
pub mod switch {
    use std::sync::atomic::{AtomicBool, Ordering};

    static PRIVATE_MESSAGES: AtomicBool = AtomicBool::new(ON);

    /// What it starts with.
    const ON: bool = cfg!(test) || option_env!("POOCH_PRIVATE_MESSAGES").is_some();

    /// Whether private messages go through the mailbox here.
    pub fn is_on() -> bool {
        PRIVATE_MESSAGES.load(Ordering::Relaxed)
    }

    /// Turns it on for this process (tests and measurements).
    #[doc(hidden)]
    pub fn turn_on() {
        PRIVATE_MESSAGES.store(true, Ordering::Relaxed);
    }
}

/// Channel byte for these frames. A server or app that doesn't know it
/// ignores them.
pub const CH_MAIL: u8 = 3;

/// The sizes an envelope can have.
pub const SIZES: [usize; 5] = [2048, 4096, 8192, 16384, 28672];

/// Days that something waits for a device.
pub const KEEP_DAYS: u32 = 90;

/// The most IDs, or receipts, in one message.
pub(crate) const MAX_IDS: usize = 256;

/// An envelope's ID: its hash.
pub type EnvelopeId = Hash;

/// One start of the server, until the next.
pub type Run = [u8; 16];

/// What the server gives for an envelope that it took. Only the server can
/// read it: it says when that was, by a count that nobody else may know.
pub type Receipt = [u8; 64];

/// Why the server doesn't take an envelope.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotTaken {
    /// That isn't a member's device, or not any more.
    Gone,
    /// Too much waits for that device already, or altogether. Try again
    /// later.
    Full,
    /// This person has handed over as much as anybody may at once.
    Slow,
    /// Somebody was just put out, and the server hasn't signed that yet. In
    /// a moment.
    Soon,
    /// This server knows no envelopes of that size.
    Size,
    /// Something that this version doesn't know.
    Other(u64),
}

impl NotTaken {
    fn number(self) -> u64 {
        match self {
            NotTaken::Gone => 0,
            NotTaken::Full => 1,
            NotTaken::Slow => 2,
            NotTaken::Soon => 3,
            NotTaken::Size => 4,
            NotTaken::Other(n) => n,
        }
    }

    fn from_number(n: u64) -> NotTaken {
        let known = [
            NotTaken::Gone,
            NotTaken::Full,
            NotTaken::Slow,
            NotTaken::Soon,
            NotTaken::Size,
        ];
        let known = known.into_iter().find(|w| w.number() == n);
        known.unwrap_or(NotTaken::Other(n))
    }
}

/// A frame on [`CH_MAIL`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MailMsg {
    /// Server → app: there is a mailbox here.
    Hello {
        /// Random, and new whenever the server starts.
        run: Run,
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
        /// The proof.
        receipt: Receipt,
    },
    /// Server → app: I don't take it, or not any longer (a copy for another
    /// device of yours, if there is no room for it).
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
        /// If somebody was put out while it waited: the way to the root
        /// that the server's statement carries.
        way: Option<Way>,
        /// The envelope.
        envelope: Vec<u8>,
    },
    /// Device → server: these are on my disk (or worth nothing).
    Got {
        /// Which.
        ids: Vec<EnvelopeId>,
    },
    /// Server → device: so many are gone that this device never got.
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
    /// App → server: do you still know these?
    Check {
        /// From an earlier run.
        receipts: Vec<Receipt>,
    },
    /// Server → app: the answer.
    Checked {
        /// What these are for was here when I started.
        known: Vec<Receipt>,
        /// I know nothing of these.
        lost: Vec<Receipt>,
    },
}

fn some<T>(all: Vec<T>) -> Result<Vec<T>, WireError> {
    if all.len() > MAX_IDS {
        return Err(WireError::Shape("too many at once".into()));
    }
    Ok(all)
}

fn ids(d: &mut Dec<'_>) -> Result<Vec<Hash>, WireError> {
    some(d.list(|d| d.hash())?)
}

fn receipts(d: &mut Dec<'_>) -> Result<Vec<Receipt>, WireError> {
    some(d.list(sized)?)
}

pub(crate) fn sized<const N: usize>(d: &mut Dec<'_>) -> Result<[u8; N], WireError> {
    <[u8; N]>::try_from(d.bytes()?).map_err(|_| WireError::Shape(format!("not {N} bytes")))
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
        let ids = |e: &mut Enc, ids: &[Hash]| {
            e.list(ids, |e, h| {
                e.hash(h);
            });
        };
        let receipts = |e: &mut Enc, all: &[Receipt]| {
            e.list(all, |e, r| {
                e.bytes(r);
            });
        };
        match self {
            MailMsg::Hello { run } => {
                e.array(2).u64(0).bytes(run);
            }
            MailMsg::Collect => {
                e.array(1).u64(1);
            }
            MailMsg::Drop { to, envelope } => {
                e.array(3).u64(2).key(to).bytes(envelope);
            }
            MailMsg::Dropped { id, receipt } => {
                e.array(3).u64(3).hash(id).bytes(receipt);
            }
            MailMsg::NotTaken { id, why } => {
                e.array(3).u64(4).hash(id).u64(why.number());
            }
            MailMsg::Mail { id, way, envelope } => {
                e.array(4).u64(5).hash(id);
                e.opt(way, |e, w| w.write(e)).bytes(envelope);
            }
            MailMsg::Got { ids: all } => {
                e.array(2).u64(6);
                ids(&mut e, all);
            }
            MailMsg::Missed { tally, count } => {
                e.array(3).u64(7).hash(tally).u64(*count);
            }
            MailMsg::GotMissed { tally, count } => {
                e.array(3).u64(8).hash(tally).u64(*count);
            }
            MailMsg::Fetched { ids: all } => {
                e.array(2).u64(9);
                ids(&mut e, all);
            }
            MailMsg::Check { receipts: all } => {
                e.array(2).u64(10);
                receipts(&mut e, all);
            }
            MailMsg::Checked { known, lost } => {
                e.array(3).u64(11);
                receipts(&mut e, known);
                receipts(&mut e, lost);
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
                    0 | 6 | 9 | 10 => 2,
                    2 | 3 | 4 | 7 | 8 | 11 => 3,
                    5 => 4,
                    _ => return Err(WireError::Shape(format!("unknown mail message {tag}"))),
                };
                if n != want {
                    return Err(WireError::Shape("mail message length".into()));
                }
                Ok(match tag {
                    0 => MailMsg::Hello { run: sized(d)? },
                    1 => MailMsg::Collect,
                    2 => MailMsg::Drop {
                        to: d.key()?,
                        envelope: d.bytes()?.to_vec(),
                    },
                    3 => MailMsg::Dropped {
                        id: d.hash()?,
                        receipt: sized(d)?,
                    },
                    4 => MailMsg::NotTaken {
                        id: d.hash()?,
                        why: NotTaken::from_number(d.u64()?),
                    },
                    5 => MailMsg::Mail {
                        id: d.hash()?,
                        way: d.opt(Way::read)?,
                        envelope: d.bytes()?.to_vec(),
                    },
                    6 => MailMsg::Got { ids: ids(d)? },
                    7 => MailMsg::Missed {
                        tally: d.hash()?,
                        count: d.u64()?,
                    },
                    8 => MailMsg::GotMissed {
                        tally: d.hash()?,
                        count: d.u64()?,
                    },
                    9 => MailMsg::Fetched { ids: ids(d)? },
                    10 => MailMsg::Check {
                        receipts: receipts(d)?,
                    },
                    _ => MailMsg::Checked {
                        known: receipts(d)?,
                        lost: receipts(d)?,
                    },
                })
            },
            |m| m.encode(),
        )
    }
}
