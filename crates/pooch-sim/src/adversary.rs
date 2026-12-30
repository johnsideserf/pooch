//! Malicious peers.
//!
//! An [`Adversary`] does not run a [`pooch_sync::SyncNode`]. It speaks just
//! enough of the protocol to get past `Hello`, then does one bad thing,
//! over and over:
//!
//! - [`Attack::Oversized`]: frames over the receiver's limit, written
//!   straight onto the wire (a correct transport would refuse to send
//!   them).
//! - [`Attack::Garbage`]: frames that are not sync messages.
//! - [`Attack::MissingParents`]: advertises heads it does not have, and
//!   answers every request with fresh, correctly signed entries whose
//!   parents do not exist anywhere, forever.
//! - [`Attack::DuplicateFlood`]: floods copies of the same messages
//!   (heads, unsolicited entries, requests).
//! - [`Attack::ImpostorServer`]: claims to be the community server.
//!
//! Each run is driven by the simulator's seeded RNG, so it replays exactly.

use pooch_crypto::hash_blake3;
use pooch_sync::{LogHeads, Message, Role};
use pooch_transport::{MAX_FRAME, PeerId, TransportEvent};
use pooch_transport_mem::SimRng;
use pooch_wire::body::{Body, ChannelCreate};
use pooch_wire::{CommunityId, EntryId, SignedEntry};

use crate::author::Author;

/// What an adversary does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Attack {
    /// Frames over the limit, past the sender's transport.
    Oversized,
    /// Random bytes and malformed messages.
    Garbage,
    /// Entries whose parents never arrive.
    MissingParents,
    /// The same messages, many times per tick.
    DuplicateFlood,
    /// `Hello` claiming the server role.
    ImpostorServer,
}

/// Frames the adversary wants sent: (to, bytes, raw). `raw` frames skip the
/// sender's transport checks.
pub type Outgoing = Vec<(PeerId, Vec<u8>, bool)>;

/// A malicious peer.
#[derive(Debug)]
pub struct Adversary {
    attack: Attack,
    genesis: SignedEntry,
    community: CommunityId,
    author: Author,
    targets: Vec<PeerId>,
    rng: SimRng,
    up: Vec<PeerId>,
    next_seq: u64,
    frames: u64,
    bytes: u64,
}

/// Messages a flooder sends per peer per tick.
const FLOOD_PER_TICK: usize = 64;

impl Adversary {
    /// An adversary that dials `targets`.
    pub fn new(
        attack: Attack,
        genesis: SignedEntry,
        author: Author,
        targets: Vec<PeerId>,
        rng: SimRng,
    ) -> Adversary {
        Adversary {
            attack,
            community: genesis.id(),
            genesis,
            next_seq: author.next_seq(),
            author,
            targets,
            rng,
            up: Vec::new(),
            frames: 0,
            bytes: 0,
        }
    }

    /// The attack.
    pub fn attack(&self) -> Attack {
        self.attack
    }

    /// The peers it dials.
    pub fn targets(&self) -> &[PeerId] {
        &self.targets
    }

    /// Frames it has sent.
    pub fn frames_sent(&self) -> u64 {
        self.frames
    }

    /// Bytes it has sent.
    pub fn bytes_sent(&self) -> u64 {
        self.bytes
    }

    fn push(&mut self, out: &mut Outgoing, to: PeerId, bytes: Vec<u8>, raw: bool) {
        self.frames += 1;
        self.bytes += bytes.len() as u64;
        out.push((to, bytes, raw));
    }

    fn hello(&self) -> Vec<u8> {
        let role = if self.attack == Attack::ImpostorServer {
            Role::Server
        } else {
            Role::Member
        };
        Message::Hello {
            community: self.community,
            role,
            direct: true,
        }
        .encode()
    }

    /// A random ID nobody has.
    fn phantom(&mut self) -> EntryId {
        hash_blake3(&self.rng.next_u64().to_le_bytes())
    }

    /// A correctly signed membership entry whose parent does not exist.
    fn orphan(&mut self) -> SignedEntry {
        let parent = self.phantom();
        let seq = self.next_seq;
        self.next_seq += 1;
        self.author.sign_with_seq(
            seq,
            self.community,
            self.community,
            &Body::ChannelCreate(ChannelCreate {
                name: format!("x{seq}"),
                topic: String::new(),
            }),
            &[parent],
            &[],
            0,
        )
    }

    /// Handles one transport event.
    pub fn on_event(&mut self, ev: TransportEvent, out: &mut Outgoing) {
        match ev {
            TransportEvent::PeerUp { peer, .. } => {
                if !self.up.contains(&peer) {
                    self.up.push(peer);
                }
                let hello = self.hello();
                self.push(out, peer, hello, false);
                if self.attack == Attack::MissingParents {
                    let fake = self.phantom();
                    let heads = Message::Heads(vec![LogHeads {
                        log: self.community,
                        heads: vec![fake],
                    }])
                    .encode();
                    self.push(out, peer, heads, false);
                }
            }
            TransportEvent::PeerGone { peer, .. } => self.up.retain(|p| *p != peer),
            TransportEvent::Frame { from, frame } => {
                if self.attack != Attack::MissingParents {
                    return;
                }
                // Answer every request with orphans and claim nothing is
                // missing, so the victim keeps asking for the parents.
                if let Ok(Message::Want {
                    req, max_entries, ..
                }) = Message::decode(frame.as_bytes())
                {
                    let n = (max_entries as usize).clamp(1, 64);
                    let entries: Vec<Vec<u8>> =
                        (0..n).map(|_| self.orphan().bytes().to_vec()).collect();
                    let sent = entries.len() as u32;
                    let m = Message::Entries { req, entries }.encode();
                    self.push(out, from, m, false);
                    let done = Message::Done {
                        req,
                        sent,
                        not_found: Vec::new(),
                    }
                    .encode();
                    self.push(out, from, done, false);
                }
            }
        }
    }

    /// Does this tick's damage.
    pub fn tick(&mut self, _now: u64, out: &mut Outgoing) {
        let peers = self.up.clone();
        for peer in peers {
            match self.attack {
                Attack::Oversized => {
                    let len = MAX_FRAME + 1 + self.rng.index(4096);
                    self.push(out, peer, vec![0xA5; len], true);
                }
                Attack::Garbage => {
                    let len = 1 + self.rng.index(512);
                    let bytes: Vec<u8> = (0..len).map(|_| self.rng.below(256) as u8).collect();
                    self.push(out, peer, bytes, false);
                }
                Attack::MissingParents => {
                    // Keep advertising new phantom heads.
                    let fake = self.phantom();
                    let heads = Message::Heads(vec![LogHeads {
                        log: self.community,
                        heads: vec![fake],
                    }])
                    .encode();
                    self.push(out, peer, heads, false);
                }
                Attack::DuplicateFlood => {
                    let heads = Message::Heads(vec![LogHeads {
                        log: self.community,
                        heads: vec![self.community],
                    }])
                    .encode();
                    let entries = Message::Entries {
                        req: 7,
                        entries: vec![self.genesis.bytes().to_vec()],
                    }
                    .encode();
                    let want = Message::Want {
                        req: 9,
                        ids: vec![self.community],
                        have: Vec::new(),
                        max_entries: 256,
                    }
                    .encode();
                    for i in 0..FLOOD_PER_TICK {
                        let m = match i % 3 {
                            0 => heads.clone(),
                            1 => entries.clone(),
                            _ => want.clone(),
                        };
                        self.push(out, peer, m, false);
                    }
                }
                Attack::ImpostorServer => {
                    let hello = self.hello();
                    self.push(out, peer, hello, false);
                }
            }
        }
    }
}
