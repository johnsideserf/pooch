//! # pooch-sync
//!
//! The sync protocol (protocol-outline §5.5) over the transport interface
//! (§12): exchange heads per log, fetch missing entries by hash in batches
//! that fit one frame, validate them with `pooch-log`, fetch ancestors of
//! entries whose parents are missing, and detect a server that shows
//! different members different views.
//!
//! - [`SyncNode`]: the sans-IO state machine. Feed it transport events and
//!   a logical clock; drain [`Output`]s.
//! - [`msg`]: the messages and their deterministic CBOR encoding, with a
//!   version field.
//! - [`pump`] / [`flush`]: move events and outputs between a node and any
//!   [`Transport`].
//! - Spike 8: heads statements are also the community's anchor. Every
//!   verified statement goes to the store's book (`pooch-log`'s `anchor`
//!   module), nodes exchange the statements they keep by ID
//!   (`StatementIds` / `WantStatements`), and an admin with a [`Signer`]
//!   sequences while the server is out of reach.
//!
//! Bodies are still plaintext (no MLS until spike 4).

mod config;
pub mod msg;
mod node;
mod parts;

pub use config::{GivenBack, Limits, NodeConfig, Signer};
pub use msg::{ForkKind, ForkProof, HeadsStatement, LogHeads, Message, Role, StatementDelta};
pub use node::{
    CloseReason, DEVICE_BURST, GRACE, KEY_BURST, LOOSE_ENDS, LocalError, NotTaken, Output,
    PERSON_BURST, POINT_EVERY, RECOVERIES, RECOVERY_EVERY, RejectReason, SyncNode, SyncStats,
    WRITE_BURST, WRITE_EVERY,
};

use pooch_transport::Transport;

/// Hands every waiting transport event to the node, then sends the node's
/// output. Returns the number of events handled.
pub fn pump<T: Transport + ?Sized>(node: &mut SyncNode, transport: &mut T) -> usize {
    let mut n = 0;
    while let Some(ev) = transport.poll_event() {
        node.handle_event(ev);
        n += 1;
    }
    flush(node, transport);
    n
}

/// Sends the node's output through the transport. A frame for a peer that
/// is no longer connected is dropped: the transport reports the peer gone,
/// and sync retries later.
pub fn flush<T: Transport + ?Sized>(node: &mut SyncNode, transport: &mut T) {
    while let Some(out) = node.poll_output() {
        match out {
            Output::Send { to, frame } => {
                let _ = transport.send(&to, frame);
            }
            Output::Disconnect { peer, .. } => transport.disconnect(&peer),
        }
    }
}
