//! # pooch-transport
//!
//! The transport interface the data layer sees (protocol-outline §12).
//! Everything above it (`pooch-sync`) talks in **frames**: bounded byte
//! strings sent to a **peer** whose identity the transport has
//! authenticated. Nothing above this trait knows whether frames travel over
//! Iroh QUIC, an in-memory simulator, or (later) Veilid or I2P.
//!
//! ## Frames
//!
//! Veilid caps `app_message` / `app_call` at 32,768 bytes, so the frame
//! budget for every transport is [`MAX_FRAME`] = 30 KiB, leaving room for
//! transport headers. A [`Frame`] can only be built at or under that limit,
//! and every transport checks again on send ([`check_frame`]) and on
//! receive, against its own [`Transport::max_frame`] (which may be smaller,
//! never larger).
//!
//! Frames may be lost, duplicated or reordered (the in-memory transport
//! does all three on purpose; Veilid is unreliable by design). The sync
//! protocol is built from idempotent, bounded messages and retries, so it
//! does not depend on the transport for ordering or delivery.
//!
//! ## The interface
//!
//! [`Transport`] is a small, poll-style, non-blocking interface:
//! `connect` starts a connection, `send` queues a frame, and
//! `poll_event` returns what happened ([`TransportEvent`]: peer up, frame
//! received, peer gone). A poll-style interface lets the deterministic
//! simulator drive many nodes from one thread, while real transports run
//! their own tasks and hand events over through a queue (they can offer an
//! async "wait for the next event" helper of their own).
//!
//! §12 also lists `request(bytes) -> bytes`, `open_stream()` and a
//! `publish` / `lookup` mailbox. Request/response is built one layer up
//! (sync messages carry request IDs, so it works over unreliable frames);
//! streams and the mailbox are not needed by spike 2 and are left out.

use core::fmt;

/// The largest frame any transport carries: 30 KiB, which fits Veilid's
/// 32 KiB message cap with room for headers (§12).
pub const MAX_FRAME: usize = 30 * 1024;

/// A peer's transport identity, authenticated by the transport (for Iroh,
/// the endpoint's Ed25519 public key).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PeerId(pub [u8; 32]);

impl PeerId {
    /// The raw bytes.
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl fmt::Debug for PeerId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "peer:")?;
        for b in &self.0[..4] {
            write!(f, "{b:02x}")?;
        }
        Ok(())
    }
}

/// A frame: a byte string no longer than [`MAX_FRAME`].
#[derive(Clone, PartialEq, Eq)]
pub struct Frame(Vec<u8>);

impl Frame {
    /// Wraps `bytes` if they fit in [`MAX_FRAME`].
    pub fn new(bytes: Vec<u8>) -> Result<Frame, TransportError> {
        Frame::with_limit(bytes, MAX_FRAME)
    }

    /// Wraps `bytes` if they fit in `limit` (and in [`MAX_FRAME`]).
    pub fn with_limit(bytes: Vec<u8>, limit: usize) -> Result<Frame, TransportError> {
        let max = limit.min(MAX_FRAME);
        if bytes.len() > max {
            Err(TransportError::FrameTooLarge {
                len: bytes.len(),
                max,
            })
        } else {
            Ok(Frame(bytes))
        }
    }

    /// The bytes.
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    /// The bytes, by value.
    pub fn into_bytes(self) -> Vec<u8> {
        self.0
    }

    /// Length in bytes.
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// True for an empty frame.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl fmt::Debug for Frame {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Frame({} bytes)", self.0.len())
    }
}

/// Checks a frame against a transport's limit before sending.
pub fn check_frame(frame: &Frame, max_frame: usize) -> Result<(), TransportError> {
    let max = max_frame.min(MAX_FRAME);
    if frame.len() > max {
        Err(TransportError::FrameTooLarge {
            len: frame.len(),
            max,
        })
    } else {
        Ok(())
    }
}

/// Where and how to reach a peer: the identity the transport must
/// authenticate, plus transport-specific address bytes (for Iroh: relay URL
/// and direct addresses; for the in-memory transport: nothing). This is
/// what an invite carries for each offered transport (§2, §14).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DialInfo {
    /// The identity the remote end must prove.
    pub peer: PeerId,
    /// Transport-specific address bytes.
    pub addr: Vec<u8>,
}

/// What a transport can do (§12).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Capabilities {
    /// Delivers frames reliably and in order on a connection.
    pub reliable: bool,
    /// Offers byte streams (unused by spike 2).
    pub streams: bool,
    /// Hides the IP address from peers.
    pub hides_ip: bool,
    /// Typical round-trip time in milliseconds.
    pub typical_rtt_ms: u32,
}

/// Why a peer went away.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GoneReason {
    /// Closed by either side.
    Closed,
    /// Could not be reached (dial failed, partitioned, crashed).
    Unreachable,
    /// The peer sent a frame over the limit; the transport dropped the
    /// connection without reading it.
    OversizedFrame {
        /// Declared or actual length.
        len: usize,
    },
    /// The remote proved a different identity than the dial info named.
    WrongIdentity,
    /// Any other transport error.
    Error(String),
}

/// Something that happened on a transport.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TransportEvent {
    /// A connection to `peer` is ready for frames.
    PeerUp {
        /// The authenticated peer.
        peer: PeerId,
        /// True if the peer dialled us.
        inbound: bool,
    },
    /// A frame arrived from `from`.
    Frame {
        /// The authenticated sender.
        from: PeerId,
        /// The frame.
        frame: Frame,
    },
    /// The connection to `peer` ended.
    PeerGone {
        /// The peer.
        peer: PeerId,
        /// Why.
        reason: GoneReason,
    },
}

/// Transport errors.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TransportError {
    /// A frame over the limit.
    FrameTooLarge {
        /// The frame's length.
        len: usize,
        /// The limit.
        max: usize,
    },
    /// No connection to this peer.
    NotConnected(PeerId),
    /// Dial info this transport cannot use.
    BadDialInfo(String),
    /// The transport is shut down.
    Closed,
    /// Anything else.
    Other(String),
}

impl fmt::Display for TransportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TransportError::FrameTooLarge { len, max } => {
                write!(f, "frame of {len} bytes is over the {max}-byte limit")
            }
            TransportError::NotConnected(p) => write!(f, "not connected to {p:?}"),
            TransportError::BadDialInfo(m) => write!(f, "bad dial info: {m}"),
            TransportError::Closed => f.write_str("transport closed"),
            TransportError::Other(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for TransportError {}

/// A transport (§12): connections to authenticated peers carrying bounded
/// frames.
///
/// All methods are non-blocking. Results of `connect` and incoming frames
/// arrive later through [`Transport::poll_event`].
pub trait Transport {
    /// Our own identity on this transport.
    fn local_peer(&self) -> PeerId;

    /// Our dial info, for invites.
    fn dial_info(&self) -> DialInfo;

    /// The largest frame this transport carries; never above [`MAX_FRAME`].
    fn max_frame(&self) -> usize;

    /// What this transport can do.
    fn capabilities(&self) -> Capabilities;

    /// Starts connecting. Success is reported as [`TransportEvent::PeerUp`],
    /// failure as [`TransportEvent::PeerGone`]. Connecting to a peer that
    /// is already connected does nothing.
    fn connect(&mut self, to: &DialInfo) -> Result<(), TransportError>;

    /// Queues a frame for a connected peer. Frames over
    /// [`Transport::max_frame`] are refused.
    fn send(&mut self, to: &PeerId, frame: Frame) -> Result<(), TransportError>;

    /// How many more frames can be queued for a peer now. Beyond that,
    /// [`Transport::send`] refuses them.
    fn room(&self, to: &PeerId) -> usize {
        let _ = to;
        usize::MAX
    }

    /// Closes the connection to a peer, if any.
    fn disconnect(&mut self, peer: &PeerId);

    /// The next event, if one is waiting.
    fn poll_event(&mut self) -> Option<TransportEvent>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_limit_is_enforced() {
        assert!(Frame::new(vec![0; MAX_FRAME]).is_ok());
        assert_eq!(
            Frame::new(vec![0; MAX_FRAME + 1]),
            Err(TransportError::FrameTooLarge {
                len: MAX_FRAME + 1,
                max: MAX_FRAME
            })
        );
        assert!(Frame::with_limit(vec![0; 100], 99).is_err());
        // A larger custom limit is capped at MAX_FRAME.
        assert!(Frame::with_limit(vec![0; MAX_FRAME + 1], 1 << 20).is_err());
    }

    #[test]
    fn check_frame_uses_the_smaller_limit() {
        let f = Frame::new(vec![0; 2000]).unwrap();
        assert!(check_frame(&f, 2000).is_ok());
        assert!(check_frame(&f, 1999).is_err());
    }

    #[test]
    fn veilid_budget() {
        // 30 KiB plus generous headers still fits a Veilid app_message.
        const { assert!(MAX_FRAME + 2048 <= 32_768) };
    }
}
