//! # pooch-core
//!
//! An early cut of `pooch-core` and `pooch-server` (protocol-outline §3)
//! for spike 3: everything a host, a member or an agent does, with the
//! persistence from `pooch-store`, the control channel that authenticates
//! peers before sync, invite joins, device add, and the reachability
//! ladder.
//!
//! The protocol logic is **sans-IO**: [`host::HostCore`],
//! [`member::MemberCore`] and [`member::Enroll`] implement [`Core`], turning
//! transport events and ticks into [`Out`]puts. [`step`] drives a core over
//! any [`Transport`] (the in-memory one in deterministic tests);
//! [`net`] drives it over real Iroh with Tokio.
//!
//! From spike 4, content is **end-to-end encrypted** ([`group`]): every
//! host and member runs a [`pooch_group::Engine`], a joiner submits a real
//! MLS KeyPackage entry with its join, the host answers with the MLS
//! Welcome when it has one, and every content body is sealed with the
//! channel's period key. Stores refuse plaintext content.
//!
//! Spike 5 makes it usable: posts, edits, reactions and task updates go
//! through a persistent [`outbox`] (sent in order, exactly once, sealed at
//! send time), MLS state lives in an incremental crash-safe store
//! ([`group`]), and [`channels`] covers channels, restricted channels and
//! DMs end to end. The desktop app's facade is the `pooch-client` crate.
//!
//! Spike 7 adds [`people`] (display names, nicknames, presence, agent
//! pause and mute), channel topics and restricting an existing channel
//! ([`channels`]), and agent approvals ([`approvals`]).
//!
//! Spike 9 adds [`files`]: encrypted files and pictures in messages.
//!
//! Spike 10 adds [`moderation`] (remove, ban, roles, what waits for the
//! owner, the moderation log) and [`cleanup`] (deleting a banned person's
//! messages).
//!
//! Spike 12 adds [`threads`] (threads on messages, tasks and lists of
//! them) and [`due`] (days without a time zone).
//!
//! Spike 14 adds [`checks`] (whom you compared numbers with, on this device
//! only) and [`faces`] (who could be mistaken for whom).

pub mod approvals;
pub mod channels;
pub mod checks;
pub mod cleanup;
pub mod control;
pub mod device;
pub mod device_news;
pub mod devices;
pub mod doctor;
pub mod due;
pub mod entries;
pub mod error;
pub mod faces;
pub mod files;
pub mod firewall;
pub mod group;
pub mod host;
pub mod joining;
pub mod mail;
pub mod member;
pub mod memnet;
pub mod moderation;
#[cfg(test)]
mod moderation_tests;
pub mod net;
pub mod outbox;
pub mod people;
pub mod places;
#[cfg(test)]
mod places_tests;
pub mod profile;
pub mod reach;
pub mod recovery;
mod relaying;
mod report;
pub mod search;
pub mod send;
pub mod setup;
#[cfg(test)]
mod spike14_tests;
#[cfg(test)]
mod spike15_tests;
#[cfg(test)]
mod spike16_tests;
#[cfg(test)]
mod spike17_tests;
#[cfg(test)]
mod spike7_tests;
pub mod threads;
#[cfg(test)]
mod threads_tests;
mod upnp;

pub use error::CoreError;

/// Which Pooch this is, for people: the version, and for a package also the
/// commit it was made from (`packaging/linux/build.sh` sets `POOCH_BUILD`).
pub const VERSION: &str = match option_env!("POOCH_BUILD") {
    Some(build) => build,
    None => env!("CARGO_PKG_VERSION"),
};

use pooch_transport::{DialInfo, Frame, PeerId, Transport, TransportEvent};

/// Something a core wants done.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Out {
    /// Send a frame (channel byte included).
    Send {
        /// To whom.
        to: PeerId,
        /// The bytes.
        bytes: Vec<u8>,
    },
    /// Close a connection.
    Disconnect(PeerId),
    /// Open a connection.
    Connect(DialInfo),
    /// Something couldn't be sent.
    Unsent(TooLarge),
}

impl Out {
    fn unsent((what, len): (&'static str, usize)) -> Out {
        Out::Unsent(TooLarge {
            what: what.into(),
            len,
        })
    }
}

/// A message that is too large to be sent, and so wasn't. There shouldn't be
/// any: whoever drives a [`Core`] has to say so where somebody can see it
/// (for the server's first message it would mean that nobody can sign in,
/// and nothing would say why).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TooLarge {
    /// What kind of message. Never what is in it.
    pub what: String,
    /// Its bytes.
    pub len: usize,
}

impl std::fmt::Display for TooLarge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let TooLarge { what, len } = self;
        write!(
            f,
            "a message is too large and wasn't sent: {what}, {len} bytes"
        )
    }
}

impl std::error::Error for TooLarge {}

/// What kind of message a frame holds.
fn kind_of(frame: &[u8]) -> String {
    let (Some(ch), rest) = (frame.first(), frame.get(1..).unwrap_or_default()) else {
        return "empty".into();
    };
    match *ch {
        control::CH_CONTROL => control::Control::decode(rest)
            .map_or_else(|_| "control".into(), |c| format!("control {}", c.name())),
        control::CH_SYNC => "sync".into(),
        mail::CH_MAIL => "mail".into(),
        _ => "file".into(),
    }
}

/// A sans-IO protocol participant.
pub trait Core {
    /// Feeds one transport event.
    fn handle(&mut self, ev: TransportEvent);
    /// Advances logical time by one tick.
    fn on_tick(&mut self);
    /// How much room the transport has for each peer. Asked before
    /// [`Core::drain`]; what takes many frames waits for it.
    fn room(&mut self, _of: &dyn Fn(&PeerId) -> usize) {}
    /// Persists what must be durable, then returns what to send.
    fn drain(&mut self) -> Result<Vec<Out>, CoreError>;
}

/// Carries out a core's outputs on a transport. A frame for a peer that
/// has gone is dropped (the core hears about it from the transport). One
/// that is too large is an error; everything else is sent all the same.
pub fn apply<T: Transport + ?Sized>(outs: Vec<Out>, t: &mut T) -> Result<(), TooLarge> {
    let mut trouble = Ok(());
    for o in outs {
        match o {
            Out::Send { to, bytes } => {
                if bytes.len() > pooch_transport::MAX_FRAME {
                    trouble = Err(TooLarge {
                        what: kind_of(&bytes),
                        len: bytes.len(),
                    });
                } else if let Ok(f) = Frame::new(bytes) {
                    let _ = t.send(&to, f);
                }
            }
            Out::Disconnect(p) => t.disconnect(&p),
            Out::Connect(d) => {
                let _ = t.connect(&d);
            }
            Out::Unsent(e) => trouble = Err(e),
        }
    }
    trouble
}

/// One step over a poll-style transport: every waiting event, one tick,
/// then the outputs.
pub fn step<C: Core + ?Sized, T: Transport + ?Sized>(
    core: &mut C,
    t: &mut T,
) -> Result<(), CoreError> {
    while let Some(ev) = t.poll_event() {
        core.handle(ev);
    }
    core.on_tick();
    core.room(&|p| t.room(p));
    let outs = core.drain()?;
    apply(outs, t).map_err(|e| CoreError::Network(e.to_string()))
}
