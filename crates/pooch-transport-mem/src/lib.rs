//! # pooch-transport-mem
//!
//! A deterministic, in-memory implementation of [`pooch_transport::Transport`]
//! for the partition simulator (`pooch-sim`) and for tests.
//!
//! One [`MemNetwork`] holds every node's inbox, the set of open links and a
//! queue of frames in flight, ordered by delivery tick. Time only moves when
//! the owner calls [`MemNetwork::advance`], and every random choice (loss,
//! duplication, delay) comes from one seeded [`SimRng`], so **the same seed
//! and the same calls give the same run**, byte for byte.
//!
//! What can be scripted:
//!
//! - [`Faults`]: loss, duplication and a delay range per frame. Different
//!   delays reorder frames.
//! - [`MemNetwork::set_bandwidth`]: a limited rate per link direction, so
//!   that big transfers and small messages compete.
//! - [`MemNetwork::partition`] / [`MemNetwork::heal`]: links between groups
//!   are cut at once (both ends see [`TransportEvent::PeerGone`]); frames
//!   in flight across groups are dropped. Healing does not reconnect
//!   anything: nodes dial again, as real ones would.
//! - [`MemNetwork::crash`] / [`MemNetwork::restart`]: a crashed node loses
//!   its links and inbox. Whether it keeps its stored state is up to the
//!   simulator.
//! - [`MemNetwork::inject_raw`]: lets an adversary put arbitrary bytes on a
//!   link, bypassing the [`Frame`] type, to test what a receiver does with
//!   oversized frames or garbage.
//!
//! Every receiver checks a frame's size against its own limit before
//! handing it up. An oversized frame is never delivered: the link is cut
//! and the receiver sees `PeerGone { reason: OversizedFrame }`.
//!
//! The network is single-threaded (`Rc<RefCell<_>>`), which is all the
//! simulator needs.

use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};
use std::rc::Rc;

use pooch_transport::{
    Capabilities, DialInfo, Frame, GoneReason, MAX_FRAME, PeerId, Transport, TransportError,
    TransportEvent, check_frame,
};

/// A small deterministic random number generator (SplitMix64). Not for
/// cryptography: only for reproducible simulations.
#[derive(Clone, Debug)]
pub struct SimRng(u64);

impl SimRng {
    /// A generator seeded with `seed`.
    pub fn new(seed: u64) -> SimRng {
        SimRng(seed)
    }

    /// The next 64 random bits.
    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    /// A number in `0..n` (0 when `n` is 0).
    pub fn below(&mut self, n: u64) -> u64 {
        if n == 0 { 0 } else { self.next_u64() % n }
    }

    /// A number in `lo..=hi` (`lo` if `hi < lo`).
    pub fn range(&mut self, lo: u64, hi: u64) -> u64 {
        if hi <= lo {
            lo
        } else {
            lo + self.below(hi - lo + 1)
        }
    }

    /// True with probability `per_mille / 1000`.
    pub fn chance(&mut self, per_mille: u32) -> bool {
        per_mille > 0 && self.below(1000) < u64::from(per_mille)
    }

    /// An index into a slice of length `len` (0 when `len` is 0).
    pub fn index(&mut self, len: usize) -> usize {
        usize::try_from(self.below(len as u64)).unwrap_or(0)
    }

    /// An independent generator derived from this one.
    pub fn fork(&mut self) -> SimRng {
        SimRng::new(self.next_u64())
    }
}

/// Per-frame faults applied on send.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Faults {
    /// Chance a frame is lost, in thousandths.
    pub drop_per_mille: u32,
    /// Chance a frame is delivered twice, in thousandths.
    pub dup_per_mille: u32,
    /// Smallest delay in ticks (at least 1).
    pub min_delay: u64,
    /// Largest delay in ticks.
    pub max_delay: u64,
}

impl Faults {
    /// No loss, no duplication, one tick of delay.
    pub const NONE: Faults = Faults {
        drop_per_mille: 0,
        dup_per_mille: 0,
        min_delay: 1,
        max_delay: 1,
    };
}

impl Default for Faults {
    fn default() -> Self {
        Faults::NONE
    }
}

/// Counters over the whole network.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NetStats {
    /// Frames accepted by `send` (before loss).
    pub frames_sent: u64,
    /// Frames handed to a receiver.
    pub frames_delivered: u64,
    /// Frames lost to faults, partitions or closed links.
    pub frames_dropped: u64,
    /// Extra copies created by duplication faults.
    pub frames_duplicated: u64,
    /// Bytes accepted by `send`.
    pub bytes_sent: u64,
    /// The largest frame accepted by `send`.
    pub largest_frame_sent: usize,
    /// The largest frame handed to a receiver.
    pub largest_frame_delivered: usize,
    /// Frames refused by a receiver for being over its limit.
    pub oversized_rejected: u64,
}

#[derive(Debug)]
enum Packet {
    Handshake,
    /// A frame sent on one incarnation of a link. Frames from an earlier
    /// connection never reach a later one, as with real connections.
    Frame {
        link_gen: u64,
        bytes: Vec<u8>,
    },
}

#[derive(Debug)]
struct InFlight {
    from: PeerId,
    to: PeerId,
    packet: Packet,
}

#[derive(Debug)]
struct NodeState {
    up: bool,
    max_frame: usize,
    inbox: VecDeque<TransportEvent>,
}

#[derive(Debug)]
struct Net {
    rng: SimRng,
    now: u64,
    next_seq: u64,
    nodes: BTreeMap<PeerId, NodeState>,
    /// Open links and their generation (a new number per connection).
    links: BTreeMap<(PeerId, PeerId), u64>,
    next_gen: u64,
    queue: BTreeMap<(u64, u64), InFlight>,
    faults: Faults,
    /// Bytes per tick each direction of a link carries; `None`: no limit.
    bandwidth: Option<u64>,
    /// Most frames under way in each direction of a link; `None`: no limit.
    most_queued: Option<usize>,
    /// When each direction is free again, in bytes sent since tick 0.
    busy: BTreeMap<(PeerId, PeerId), u64>,
    groups: Option<BTreeMap<PeerId, usize>>,
    stats: NetStats,
    recorded: Option<Vec<Recorded>>,
    faults_for: Option<u8>,
}

/// A frame as somebody on the wire sees it (see [`MemNetwork::record`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Recorded {
    /// The tick it was sent at.
    pub tick: u64,
    /// Who sent it.
    pub from: PeerId,
    /// To whom.
    pub to: PeerId,
    /// The bytes.
    pub bytes: Vec<u8>,
}

fn link(a: PeerId, b: PeerId) -> (PeerId, PeerId) {
    if a <= b { (a, b) } else { (b, a) }
}

impl Net {
    fn is_up(&self, p: &PeerId) -> bool {
        self.nodes.get(p).is_some_and(|n| n.up)
    }

    fn reachable(&self, a: &PeerId, b: &PeerId) -> bool {
        if !self.is_up(a) || !self.is_up(b) {
            return false;
        }
        match &self.groups {
            None => true,
            Some(g) => match (g.get(a), g.get(b)) {
                (Some(x), Some(y)) => x == y,
                _ => a == b,
            },
        }
    }

    fn push(&mut self, to: &PeerId, ev: TransportEvent) {
        if let Some(n) = self.nodes.get_mut(to)
            && n.up
        {
            n.inbox.push_back(ev);
        }
    }

    fn delay(&mut self) -> u64 {
        let lo = self.faults.min_delay.max(1);
        let hi = self.faults.max_delay.max(lo);
        self.rng.range(lo, hi)
    }

    /// How many more frames may be under way in this direction, under
    /// [`MemNetwork::set_queue`].
    fn room(&self, from: PeerId, to: PeerId) -> usize {
        let Some(most) = self.most_queued else {
            return usize::MAX;
        };
        let same = |f: &&InFlight| (f.from, f.to) == (from, to);
        most.saturating_sub(self.queue.values().filter(same).count())
    }

    /// Ticks a frame waits for its turn on the link and for its own bytes
    /// to go out, under [`MemNetwork::set_bandwidth`].
    fn queueing(&mut self, from: PeerId, to: PeerId, len: usize) -> u64 {
        let Some(rate) = self.bandwidth else {
            return 0;
        };
        let free = self.busy.entry((from, to)).or_insert(0);
        *free = (*free).max(self.now * rate) + len as u64;
        free.div_ceil(rate).saturating_sub(self.now)
    }

    fn schedule(&mut self, delay: u64, from: PeerId, to: PeerId, packet: Packet) {
        let seq = self.next_seq;
        self.next_seq += 1;
        self.queue
            .insert((self.now + delay, seq), InFlight { from, to, packet });
    }

    /// Removes a link and tells both ends.
    fn cut(&mut self, a: PeerId, b: PeerId, reason_at_a: GoneReason, reason_at_b: GoneReason) {
        if self.links.remove(&link(a, b)).is_some() {
            self.push(
                &a,
                TransportEvent::PeerGone {
                    peer: b,
                    reason: reason_at_a,
                },
            );
            self.push(
                &b,
                TransportEvent::PeerGone {
                    peer: a,
                    reason: reason_at_b,
                },
            );
        }
    }

    /// Sends on the current link; the caller checked that it exists.
    fn send_bytes(&mut self, from: PeerId, to: PeerId, bytes: Vec<u8>) {
        let Some(link_gen) = self.links.get(&link(from, to)).copied() else {
            return;
        };
        self.stats.frames_sent += 1;
        self.stats.bytes_sent += bytes.len() as u64;
        self.stats.largest_frame_sent = self.stats.largest_frame_sent.max(bytes.len());
        if let Some(r) = &mut self.recorded {
            r.push(Recorded {
                tick: self.now,
                from,
                to,
                bytes: bytes.clone(),
            });
        }
        let wait = self.queueing(from, to, bytes.len());
        if self.faults_for.is_some_and(|c| bytes.first() != Some(&c)) {
            self.schedule(wait + 1, from, to, Packet::Frame { link_gen, bytes });
            return;
        }
        if self.rng.chance(self.faults.drop_per_mille) {
            self.stats.frames_dropped += 1;
            return;
        }
        if self.rng.chance(self.faults.dup_per_mille) {
            self.stats.frames_duplicated += 1;
            let d = wait + self.delay();
            let bytes = bytes.clone();
            self.schedule(d, from, to, Packet::Frame { link_gen, bytes });
        }
        let d = wait + self.delay();
        self.schedule(d, from, to, Packet::Frame { link_gen, bytes });
    }

    fn deliver(&mut self, f: InFlight) {
        let InFlight { from, to, packet } = f;
        match packet {
            Packet::Handshake => {
                if self.links.contains_key(&link(from, to)) {
                    return;
                }
                if self.reachable(&from, &to) {
                    let link_gen = self.next_gen;
                    self.next_gen += 1;
                    self.links.insert(link(from, to), link_gen);
                    self.push(
                        &to,
                        TransportEvent::PeerUp {
                            peer: from,
                            inbound: true,
                        },
                    );
                    self.push(
                        &from,
                        TransportEvent::PeerUp {
                            peer: to,
                            inbound: false,
                        },
                    );
                } else {
                    self.push(
                        &from,
                        TransportEvent::PeerGone {
                            peer: to,
                            reason: GoneReason::Unreachable,
                        },
                    );
                }
            }
            Packet::Frame { link_gen, bytes } => {
                let current = self.links.get(&link(from, to)) == Some(&link_gen);
                if !current || !self.reachable(&from, &to) {
                    self.stats.frames_dropped += 1;
                    return;
                }
                let limit = self
                    .nodes
                    .get(&to)
                    .map_or(MAX_FRAME, |n| n.max_frame)
                    .min(MAX_FRAME);
                if bytes.len() > limit {
                    // Never hand an oversized frame up: drop the link.
                    self.stats.oversized_rejected += 1;
                    self.cut(
                        to,
                        from,
                        GoneReason::OversizedFrame { len: bytes.len() },
                        GoneReason::Closed,
                    );
                    return;
                }
                self.stats.frames_delivered += 1;
                self.stats.largest_frame_delivered =
                    self.stats.largest_frame_delivered.max(bytes.len());
                // The length check above is the receiver's own; `Frame`
                // re-checks against MAX_FRAME.
                match Frame::with_limit(bytes, limit) {
                    Ok(frame) => self.push(&to, TransportEvent::Frame { from, frame }),
                    Err(_) => self.stats.oversized_rejected += 1,
                }
            }
        }
    }
}

/// The shared in-memory network. Cloning gives another handle to the same
/// network.
#[derive(Clone, Debug)]
pub struct MemNetwork {
    inner: Rc<RefCell<Net>>,
}

impl MemNetwork {
    /// An empty network whose random choices come from `seed`.
    pub fn new(seed: u64) -> MemNetwork {
        MemNetwork {
            inner: Rc::new(RefCell::new(Net {
                rng: SimRng::new(seed),
                now: 0,
                next_seq: 0,
                nodes: BTreeMap::new(),
                links: BTreeMap::new(),
                next_gen: 0,
                queue: BTreeMap::new(),
                faults: Faults::NONE,
                bandwidth: None,
                most_queued: None,
                busy: BTreeMap::new(),
                groups: None,
                stats: NetStats::default(),
                recorded: None,
                faults_for: None,
            })),
        }
    }

    /// Keeps a copy of every frame that is sent from now on, for tests that
    /// ask who gets what. Hands over what was recorded before.
    pub fn record(&self) -> Vec<Recorded> {
        let mut net = self.inner.borrow_mut();
        net.recorded.replace(Vec::new()).unwrap_or_default()
    }

    /// Adds a node with the standard frame limit and returns its transport.
    pub fn add_node(&self, peer: PeerId) -> MemTransport {
        self.add_node_with_limit(peer, MAX_FRAME)
    }

    /// Adds a node with its own frame limit (capped at [`MAX_FRAME`]).
    pub fn add_node_with_limit(&self, peer: PeerId, max_frame: usize) -> MemTransport {
        let max_frame = max_frame.min(MAX_FRAME);
        self.inner.borrow_mut().nodes.insert(
            peer,
            NodeState {
                up: true,
                max_frame,
                inbox: VecDeque::new(),
            },
        );
        MemTransport {
            net: self.clone(),
            me: peer,
            max_frame,
        }
    }

    /// The current tick.
    pub fn now(&self) -> u64 {
        self.inner.borrow().now
    }

    /// Moves time forward one tick and delivers everything due.
    pub fn advance(&self) {
        let mut net = self.inner.borrow_mut();
        net.now += 1;
        let now = net.now;
        while let Some(entry) = net.queue.first_entry() {
            if entry.key().0 > now {
                break;
            }
            let f = entry.remove();
            net.deliver(f);
        }
    }

    /// Sets the faults applied to frames sent from now on.
    pub fn set_faults(&self, faults: Faults) {
        self.inner.borrow_mut().faults = faults;
    }

    /// From now on the faults hit only frames that begin with this byte
    /// (`None`: all). The others take one tick and none is lost.
    pub fn set_faults_for(&self, first: Option<u8>) {
        self.inner.borrow_mut().faults_for = first;
    }

    /// Limits each direction of every link to `bytes_per_tick` (spike 9):
    /// frames queue behind each other in the order they were sent, as on
    /// a real uplink. `None` (the start) sets no limit.
    pub fn set_bandwidth(&self, bytes_per_tick: Option<u64>) {
        let mut net = self.inner.borrow_mut();
        net.bandwidth = bytes_per_tick.map(|b| b.max(1));
        net.busy.clear();
    }

    /// Refuses frames once `frames` are under way in that direction of a
    /// link, as a real transport does whose queue is full. `None` (the
    /// start) sets no limit.
    pub fn set_queue(&self, frames: Option<usize>) {
        self.inner.borrow_mut().most_queued = frames;
    }

    /// The current faults.
    pub fn faults(&self) -> Faults {
        self.inner.borrow().faults
    }

    /// Splits the network into groups. Peers not listed are isolated. Links
    /// between groups are cut at once.
    pub fn partition(&self, groups: &[Vec<PeerId>]) {
        let mut net = self.inner.borrow_mut();
        let mut map = BTreeMap::new();
        for (i, g) in groups.iter().enumerate() {
            for p in g {
                map.insert(*p, i);
            }
        }
        net.groups = Some(map);
        let links: Vec<_> = net.links.keys().copied().collect();
        for (a, b) in links {
            if !net.reachable(&a, &b) {
                net.cut(a, b, GoneReason::Unreachable, GoneReason::Unreachable);
            }
        }
    }

    /// Removes the partition. Nothing reconnects by itself.
    pub fn heal(&self) {
        self.inner.borrow_mut().groups = None;
    }

    /// True while a partition is in place.
    pub fn is_partitioned(&self) -> bool {
        self.inner.borrow().groups.is_some()
    }

    /// Takes a node down: its links are cut and its inbox emptied.
    pub fn crash(&self, peer: PeerId) {
        let mut net = self.inner.borrow_mut();
        let links: Vec<_> = net
            .links
            .keys()
            .copied()
            .filter(|(a, b)| *a == peer || *b == peer)
            .collect();
        for (a, b) in links {
            let other = if a == peer { b } else { a };
            net.cut(
                peer,
                other,
                GoneReason::Unreachable,
                GoneReason::Unreachable,
            );
        }
        if let Some(n) = net.nodes.get_mut(&peer) {
            n.up = false;
            n.inbox.clear();
        }
    }

    /// Brings a crashed node back, with an empty inbox and no links.
    pub fn restart(&self, peer: PeerId) {
        if let Some(n) = self.inner.borrow_mut().nodes.get_mut(&peer) {
            n.up = true;
            n.inbox.clear();
        }
    }

    /// True if the node is up.
    pub fn is_up(&self, peer: &PeerId) -> bool {
        self.inner.borrow().is_up(peer)
    }

    /// True if a link between `a` and `b` is open.
    pub fn connected(&self, a: &PeerId, b: &PeerId) -> bool {
        self.inner.borrow().links.contains_key(&link(*a, *b))
    }

    /// True if `a` and `b` could talk right now (both up, same group).
    pub fn reachable(&self, a: &PeerId, b: &PeerId) -> bool {
        self.inner.borrow().reachable(a, b)
    }

    /// Frames and handshakes still in flight.
    pub fn in_flight(&self) -> usize {
        self.inner.borrow().queue.len()
    }

    /// Network counters.
    pub fn stats(&self) -> NetStats {
        self.inner.borrow().stats.clone()
    }

    /// Adversary hook: puts arbitrary bytes on an open link from `from` to
    /// `to`, bypassing the [`Frame`] type and the sender's limit. The
    /// receiver still applies its own checks.
    pub fn inject_raw(
        &self,
        from: PeerId,
        to: PeerId,
        bytes: Vec<u8>,
    ) -> Result<(), TransportError> {
        let mut net = self.inner.borrow_mut();
        if !net.links.contains_key(&link(from, to)) {
            return Err(TransportError::NotConnected(to));
        }
        net.send_bytes(from, to, bytes);
        Ok(())
    }
}

/// One node's view of a [`MemNetwork`].
#[derive(Debug)]
pub struct MemTransport {
    net: MemNetwork,
    me: PeerId,
    max_frame: usize,
}

impl MemTransport {
    /// The network this transport belongs to.
    pub fn network(&self) -> &MemNetwork {
        &self.net
    }
}

impl Transport for MemTransport {
    fn local_peer(&self) -> PeerId {
        self.me
    }

    fn dial_info(&self) -> DialInfo {
        DialInfo {
            peer: self.me,
            addr: Vec::new(),
        }
    }

    fn max_frame(&self) -> usize {
        self.max_frame
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            reliable: false,
            streams: false,
            hides_ip: false,
            typical_rtt_ms: 0,
        }
    }

    fn connect(&mut self, to: &DialInfo) -> Result<(), TransportError> {
        let mut net = self.net.inner.borrow_mut();
        if !net.is_up(&self.me) {
            return Err(TransportError::Closed);
        }
        if !net.nodes.contains_key(&to.peer) || to.peer == self.me {
            return Err(TransportError::BadDialInfo(format!(
                "no node {:?} on this network",
                to.peer
            )));
        }
        if net.links.contains_key(&link(self.me, to.peer)) {
            return Ok(());
        }
        let d = net.delay();
        net.schedule(d, self.me, to.peer, Packet::Handshake);
        Ok(())
    }

    fn send(&mut self, to: &PeerId, frame: Frame) -> Result<(), TransportError> {
        check_frame(&frame, self.max_frame)?;
        let mut net = self.net.inner.borrow_mut();
        if !net.is_up(&self.me) {
            return Err(TransportError::Closed);
        }
        if !net.links.contains_key(&link(self.me, *to)) {
            return Err(TransportError::NotConnected(*to));
        }
        if net.room(self.me, *to) == 0 {
            net.stats.frames_dropped += 1;
            return Err(TransportError::Other("send queue full".into()));
        }
        net.send_bytes(self.me, *to, frame.into_bytes());
        Ok(())
    }

    fn room(&self, to: &PeerId) -> usize {
        self.net.inner.borrow().room(self.me, *to)
    }

    fn disconnect(&mut self, peer: &PeerId) {
        self.net
            .inner
            .borrow_mut()
            .cut(self.me, *peer, GoneReason::Closed, GoneReason::Closed);
    }

    fn poll_event(&mut self) -> Option<TransportEvent> {
        self.net
            .inner
            .borrow_mut()
            .nodes
            .get_mut(&self.me)
            .and_then(|n| n.inbox.pop_front())
    }
}

#[cfg(test)]
mod tests;
