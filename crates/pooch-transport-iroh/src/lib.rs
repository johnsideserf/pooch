//! # pooch-transport-iroh
//!
//! [`pooch_transport::Transport`] over Iroh QUIC (protocol outline §12),
//! configured the Pooch way:
//!
//! - **No public infrastructure.** The endpoint starts from
//!   `presets::Minimal` (a crypto provider and nothing else): no n0 relays,
//!   no DNS or pkarr address lookup, no mDNS (a separate crate, not
//!   compiled in), no portmapper (the `portmapper` feature is off). Net
//!   reports keep only the latency probe (`GET <relay>/ping`), which goes
//!   to the relay we configure and nowhere else; it is how the endpoint
//!   picks its home relay. The captive-portal check is off. DNS uses the
//!   system's resolvers only, without iroh's public fallback resolvers.
//! - **The community server is the relay.** [`CommunityRelay`] runs an
//!   `iroh-relay` server in-process; clients get its URL from the invite
//!   ([`DialAddr`]) and use it as their only relay
//!   (`RelayMode::Custom`).
//! - **Frames.** Each direction of a connection carries one QUIC
//!   unidirectional stream of length-prefixed frames (4-byte big-endian
//!   length). A length over the frame limit closes the connection before
//!   any of the frame is read.
//! - **Identity.** A peer's [`PeerId`] is its Iroh endpoint ID; Iroh's TLS
//!   handshake proves it, and a dial checks it against the dial info.
//!
//! The transport is used from inside a Tokio runtime: it spawns its tasks
//! on the runtime it was bound in. [`Transport::poll_event`] never blocks;
//! [`IrohTransport::next_event`] waits.

pub mod gate;

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use gate::Gate;
pub use gate::RelayRules;
use iroh::dns::{DnsResolver, FallbackMode};
use iroh::endpoint::{Connection, NetReportConfig, ReadExactError, VarInt, presets};
use iroh::{Endpoint, EndpointAddr, PublicKey, RelayMap, RelayMode, RelayUrl, SecretKey};
use pooch_transport::{
    Capabilities, DialInfo, Frame, GoneReason, MAX_FRAME, PeerId, Transport, TransportError,
    TransportEvent, check_frame,
};
use pooch_wire::WireError;
use pooch_wire::codec::{Dec, Enc, decode_canonical};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

/// The ALPN for Pooch sync.
pub const ALPN: &[u8] = b"pooch/sync/1";

/// Events buffered before the reader tasks wait (backpressure).
const EVENT_QUEUE: usize = 1024;
/// Frames queued per peer before `send` refuses more.
const OUT_QUEUE: usize = 256;
/// How long a dial may take.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// How long [`IrohTransport::shutdown`] waits for a graceful close.
const CLOSE_WAIT: Duration = Duration::from_secs(1);
/// The same with no live connections.
const CLOSE_WAIT_IDLE: Duration = Duration::from_millis(100);

/// QUIC close codes.
const CLOSE_BYE: u32 = 0;
const CLOSE_DUPLICATE: u32 = 1;
const CLOSE_OVERSIZED: u32 = 2;
const CLOSE_WRONG_ALPN: u32 = 3;

/// Errors setting up the transport or the relay.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IrohError {
    /// The relay URL does not parse.
    BadRelayUrl(String),
    /// A bind address was refused.
    BadBindAddr(String),
    /// Something else has the port that was asked for.
    PortInUse(String),
    /// Binding the endpoint failed.
    Bind(String),
    /// Starting the relay server failed.
    Relay(String),
}

impl fmt::Display for IrohError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            IrohError::BadRelayUrl(e) => write!(f, "bad relay URL: {e}"),
            IrohError::BadBindAddr(e) => write!(f, "bad bind address: {e}"),
            IrohError::PortInUse(e) => write!(f, "the port is in use: {e}"),
            IrohError::Bind(e) => write!(f, "cannot bind endpoint: {e}"),
            IrohError::Relay(e) => write!(f, "cannot start relay: {e}"),
        }
    }
}

/// What went wrong with a bind.
fn bind_error(e: &(dyn std::error::Error + 'static)) -> IrohError {
    let mut cause = Some(e);
    while let Some(c) = cause {
        let io = c.downcast_ref::<std::io::Error>();
        if io.is_some_and(|io| io.kind() == std::io::ErrorKind::AddrInUse) {
            return IrohError::PortInUse(e.to_string());
        }
        cause = c.source();
    }
    IrohError::Bind(e.to_string())
}

impl std::error::Error for IrohError {}

// ---------------------------------------------------------------------------
// Dial info
// ---------------------------------------------------------------------------

/// The Iroh part of a [`DialInfo`]: what an invite carries besides the
/// peer's ID. Encoded as deterministic CBOR `[1, relay_url / null,
/// [direct_addr, ...]]`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DialAddr {
    /// The relay to reach the peer through (the community server's).
    pub relay: Option<String>,
    /// Direct socket addresses to try first.
    pub direct: Vec<SocketAddr>,
}

const DIAL_ADDR_VERSION: u64 = 1;

impl DialAddr {
    /// Encodes for [`DialInfo::addr`].
    pub fn encode(&self) -> Vec<u8> {
        let mut e = Enc::new();
        e.array(3).u64(DIAL_ADDR_VERSION);
        e.opt(&self.relay, |e, r| {
            e.str(r);
        });
        let direct: Vec<String> = self.direct.iter().map(|a| a.to_string()).collect();
        e.list(&direct, |e, a| {
            e.str(a);
        });
        e.into_bytes()
    }

    /// Decodes from [`DialInfo::addr`].
    pub fn decode(bytes: &[u8]) -> Result<DialAddr, WireError> {
        decode_canonical(
            bytes,
            |d: &mut Dec<'_>| {
                d.array_of(3)?;
                let v = d.u64()?;
                if v != DIAL_ADDR_VERSION {
                    return Err(WireError::Shape(format!("dial address version {v}")));
                }
                let relay = d.opt(|d| d.str())?;
                let direct = d.list(|d| {
                    let s = d.str()?;
                    s.parse::<SocketAddr>()
                        .map_err(|e| WireError::Shape(format!("bad socket address {s}: {e}")))
                })?;
                Ok(DialAddr { relay, direct })
            },
            DialAddr::encode,
        )
    }

    fn to_endpoint_addr(&self, peer: &PeerId) -> Result<EndpointAddr, TransportError> {
        let id = PublicKey::from_bytes(&peer.0)
            .map_err(|e| TransportError::BadDialInfo(format!("bad endpoint ID: {e}")))?;
        let mut addr = EndpointAddr::new(id);
        if let Some(r) = &self.relay {
            let url: RelayUrl = r
                .parse()
                .map_err(|e| TransportError::BadDialInfo(format!("bad relay URL: {e}")))?;
            addr = addr.with_relay_url(url);
        }
        for a in &self.direct {
            addr = addr.with_ip_addr(*a);
        }
        Ok(addr)
    }
}

/// Whether `text` is the address of a relay that may be called, when
/// somebody else named it: a plain `http://host:port` or `https://host`. A
/// relay's address has nothing after the host, and iroh adds its own path to
/// whatever is there.
pub fn is_relay_url(text: &str) -> bool {
    text.parse::<RelayUrl>().is_ok_and(|u| {
        matches!(u.scheme(), "http" | "https")
            && u.host().is_some()
            && u.username().is_empty()
            && u.password().is_none()
            && u.path() == "/"
            && u.query().is_none()
            && u.fragment().is_none()
    })
}

/// The endpoint ID (public key) for an endpoint secret key, without
/// binding anything.
pub fn endpoint_id(secret_key: &[u8; 32]) -> [u8; 32] {
    *SecretKey::from_bytes(secret_key).public().as_bytes()
}

// ---------------------------------------------------------------------------
// Configuration
// ---------------------------------------------------------------------------

/// How to set up an [`IrohTransport`].
#[derive(Clone, Debug)]
pub struct IrohConfig {
    /// The endpoint's secret key; its public key is the [`PeerId`].
    pub secret_key: [u8; 32],
    /// The community relay's URL, from the invite.
    pub relay_url: Option<String>,
    /// Sockets to bind; empty means IPv4 and IPv6 on all interfaces.
    pub bind: Vec<SocketAddr>,
    /// Use the relay only: no direct UDP paths at all.
    pub relay_only: bool,
    /// Frame limit; capped at [`MAX_FRAME`].
    pub max_frame: usize,
}

impl IrohConfig {
    /// A configuration with the given key and relay and defaults otherwise.
    pub fn new(secret_key: [u8; 32], relay_url: Option<String>) -> IrohConfig {
        IrohConfig {
            secret_key,
            relay_url,
            bind: Vec::new(),
            relay_only: false,
            max_frame: MAX_FRAME,
        }
    }
}

// ---------------------------------------------------------------------------
// The transport
// ---------------------------------------------------------------------------

struct PeerEntry {
    /// Which connection this is; a replaced connection's reader must not
    /// report the peer gone.
    conn_no: u64,
    /// Which side dialled it.
    dialed_by_me: bool,
    conn: Connection,
    out: mpsc::Sender<Frame>,
}

struct Shared {
    local: PeerId,
    max_frame: usize,
    peers: Mutex<HashMap<PeerId, PeerEntry>>,
    /// Dials in progress, with the handle that cancels each. A dial whose
    /// entry is gone when it finishes was cancelled: it closes the new
    /// connection instead of attaching it.
    dialing: Mutex<HashMap<PeerId, Option<tokio::task::AbortHandle>>>,
    next_conn: AtomicU64,
    events: mpsc::Sender<TransportEvent>,
}

/// A poisoned lock only means another task panicked; the map is still
/// consistent enough to keep going.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn peer_of(conn: &Connection) -> PeerId {
    PeerId(*conn.remote_id().as_bytes())
}

/// An Iroh endpoint speaking the Pooch frame protocol.
pub struct IrohTransport {
    endpoint: Endpoint,
    shared: Arc<Shared>,
    events: mpsc::Receiver<TransportEvent>,
    relay_url: Option<String>,
    relay_only: bool,
    /// The last change of our own relay ([`IrohTransport::use_relay`]).
    relay_change: Option<JoinHandle<()>>,
    rt: tokio::runtime::Handle,
    accept_task: JoinHandle<()>,
}

impl fmt::Debug for IrohTransport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IrohTransport")
            .field("local", &self.shared.local)
            .field("relay_url", &self.relay_url)
            .finish_non_exhaustive()
    }
}

impl IrohTransport {
    /// Binds an endpoint. Must be called inside a Tokio runtime.
    pub async fn bind(cfg: IrohConfig) -> Result<IrohTransport, IrohError> {
        let relay_url = match &cfg.relay_url {
            Some(r) => Some(
                r.parse::<RelayUrl>()
                    .map_err(|e| IrohError::BadRelayUrl(e.to_string()))?,
            ),
            None => None,
        };
        // Latency probes (`GET <relay>/ping`) are how the endpoint picks its
        // home relay when relay QUIC is off; they only go to the relays in
        // our map, i.e. the community's. The captive-portal check stays off.
        let mut net_report = NetReportConfig::minimal();
        net_report.https_probes = true;
        // DNS is only needed if a relay URL names a host. Use the system's
        // resolvers and nothing else: iroh's default resolver falls back to
        // public DNS services when the system's fail.
        let dns = DnsResolver::builder()
            .with_system_defaults()
            .with_fallback_mode(FallbackMode::Never)
            .build();
        let mut b = Endpoint::builder(presets::Minimal)
            .secret_key(SecretKey::from_bytes(&cfg.secret_key))
            .alpns(vec![ALPN.to_vec()])
            .clear_address_lookup()
            .dns_resolver(dns)
            .net_report_config(net_report);
        b = match &relay_url {
            Some(url) => b.relay_mode(RelayMode::Custom(RelayMap::from(iroh::RelayConfig::new(
                url.clone(),
                None,
            )))),
            None => b.relay_mode(RelayMode::Disabled),
        };
        if cfg.relay_only || !cfg.bind.is_empty() {
            b = b.clear_ip_transports();
        }
        if !cfg.relay_only {
            for a in &cfg.bind {
                b = b
                    .bind_addr(*a)
                    .map_err(|e| IrohError::BadBindAddr(e.to_string()))?;
            }
        }
        let endpoint = b.bind().await.map_err(|e| bind_error(&e))?;
        let (tx, rx) = mpsc::channel(EVENT_QUEUE);
        let shared = Arc::new(Shared {
            local: PeerId(*endpoint.id().as_bytes()),
            max_frame: cfg.max_frame.min(MAX_FRAME),
            peers: Mutex::new(HashMap::new()),
            dialing: Mutex::new(HashMap::new()),
            next_conn: AtomicU64::new(0),
            events: tx,
        });
        let accept_task = tokio::spawn(accept_loop(endpoint.clone(), shared.clone()));
        Ok(IrohTransport {
            endpoint,
            shared,
            events: rx,
            relay_url: cfg.relay_url,
            relay_only: cfg.relay_only,
            relay_change: None,
            rt: tokio::runtime::Handle::current(),
            accept_task,
        })
    }

    /// Waits for the next event. `None` once the transport is shut down.
    pub async fn next_event(&mut self) -> Option<TransportEvent> {
        self.events.recv().await
    }

    /// Waits until the endpoint has connected to its relay (no-op without
    /// one).
    pub async fn online(&self) {
        if self.relay_url.is_some() {
            self.endpoint.online().await;
        }
    }

    /// Makes `url` the endpoint's own relay, and lets go of the one it had:
    /// otherwise it would go on knocking at an address that may be somebody
    /// else's now.
    pub fn use_relay(&mut self, url: &str) {
        if self.relay_url.as_deref() == Some(url) {
            return;
        }
        let Ok(new) = url.parse::<RelayUrl>() else {
            return;
        };
        let old = self.relay_url.replace(url.to_string());
        let old = old.and_then(|o| o.parse::<RelayUrl>().ok());
        let endpoint = self.endpoint.clone();
        let before = self.relay_change.take();
        self.relay_change = Some(self.rt.spawn(async move {
            // One after the other, or the first could take out what a later
            // one put in.
            if let Some(before) = before {
                let _ = before.await;
            }
            let config = Arc::new(iroh::RelayConfig::new(new.clone(), None));
            endpoint.insert_relay(new, config).await;
            if let Some(old) = old {
                endpoint.remove_relay(&old).await;
            }
        }));
    }

    /// Peers with an open connection.
    pub fn connected(&self) -> Vec<PeerId> {
        lock(&self.shared.peers).keys().copied().collect()
    }

    /// Closes every connection and the endpoint.
    pub async fn shutdown(self) {
        self.accept_task.abort();
        // Cancel dials in progress first: closing the endpoint otherwise
        // waits for them (up to the connect timeout when the other side is
        // unreachable).
        let dials: Vec<_> = lock(&self.shared.dialing).drain().collect();
        for (_, task) in dials {
            if let Some(task) = task {
                task.abort();
            }
        }
        // Live connections close in well under this; with none there is
        // nobody to tell, and a relay that can't be reached mustn't hold up
        // a command's exit.
        let wait = if lock(&self.shared.peers).is_empty() {
            CLOSE_WAIT_IDLE
        } else {
            CLOSE_WAIT
        };
        let _ = tokio::time::timeout(wait, self.endpoint.close()).await;
    }
}

impl Drop for IrohTransport {
    fn drop(&mut self) {
        self.accept_task.abort();
    }
}

async fn accept_loop(endpoint: Endpoint, shared: Arc<Shared>) {
    while let Some(incoming) = endpoint.accept().await {
        let shared = shared.clone();
        tokio::spawn(async move {
            let Ok(conn) = incoming.await else {
                return;
            };
            if conn.alpn() != ALPN {
                conn.close(VarInt::from_u32(CLOSE_WRONG_ALPN), b"wrong alpn");
                return;
            }
            attach(shared, conn, false).await;
        });
    }
}

/// Registers a new connection. Two connections to the same peer (both
/// sides dialled at once) are resolved the same way on both ends: the one
/// dialled by the lower peer ID wins. When the same side dialled both, the
/// newer one wins: that side has lost the older one (it was restarted, or
/// its network changed), which this side would only notice much later.
async fn attach(shared: Arc<Shared>, conn: Connection, dialed_by_me: bool) {
    let peer = peer_of(&conn);
    let dialer = if dialed_by_me { shared.local } else { peer };
    let winner = shared.local.min(peer);
    let (tx, rx) = mpsc::channel(OUT_QUEUE);
    let conn_no = shared.next_conn.fetch_add(1, Ordering::Relaxed);
    {
        let mut peers = lock(&shared.peers);
        if let Some(old) = peers.get(&peer) {
            let old_alive = old.conn.close_reason().is_none();
            if old_alive && old.dialed_by_me != dialed_by_me && dialer != winner {
                conn.close(VarInt::from_u32(CLOSE_DUPLICATE), b"duplicate");
                return;
            }
            old.conn
                .close(VarInt::from_u32(CLOSE_DUPLICATE), b"replaced");
        }
        peers.insert(
            peer,
            PeerEntry {
                conn_no,
                dialed_by_me,
                conn: conn.clone(),
                out: tx,
            },
        );
    }
    let _ = shared
        .events
        .send(TransportEvent::PeerUp {
            peer,
            inbound: !dialed_by_me,
        })
        .await;
    tokio::spawn(writer(conn.clone(), rx));
    tokio::spawn(reader(shared, conn, peer, conn_no));
}

/// Sends queued frames on one unidirectional stream, length-prefixed.
async fn writer(conn: Connection, mut rx: mpsc::Receiver<Frame>) {
    let mut stream = None;
    while let Some(frame) = rx.recv().await {
        if stream.is_none() {
            match conn.open_uni().await {
                Ok(s) => stream = Some(s),
                Err(_) => return,
            }
        }
        let Some(s) = stream.as_mut() else {
            return;
        };
        let len = u32::try_from(frame.len()).unwrap_or(u32::MAX).to_be_bytes();
        if s.write_all(&len).await.is_err() || s.write_all(frame.as_bytes()).await.is_err() {
            return;
        }
    }
    if let Some(mut s) = stream {
        let _ = s.finish();
    }
}

/// Reads frames until the connection ends, then reports the peer gone
/// (unless this connection was replaced or closed locally).
async fn reader(shared: Arc<Shared>, conn: Connection, peer: PeerId, conn_no: u64) {
    let reason = 'conn: loop {
        let mut stream = match conn.accept_uni().await {
            Ok(s) => s,
            Err(_) => break GoneReason::Closed,
        };
        loop {
            let mut len = [0u8; 4];
            match stream.read_exact(&mut len).await {
                Ok(()) => {}
                // The peer finished this stream cleanly.
                Err(ReadExactError::FinishedEarly(0)) => break,
                Err(e) => break 'conn read_failure(&conn, &e.to_string()),
            }
            let n = usize::try_from(u32::from_be_bytes(len)).unwrap_or(usize::MAX);
            if n > shared.max_frame {
                conn.close(VarInt::from_u32(CLOSE_OVERSIZED), b"frame too large");
                break 'conn GoneReason::OversizedFrame { len: n };
            }
            let mut buf = vec![0u8; n];
            if let Err(e) = stream.read_exact(&mut buf).await {
                break 'conn read_failure(&conn, &e.to_string());
            }
            let Ok(frame) = Frame::with_limit(buf, shared.max_frame) else {
                break 'conn GoneReason::OversizedFrame { len: n };
            };
            if shared
                .events
                .send(TransportEvent::Frame { from: peer, frame })
                .await
                .is_err()
            {
                return; // transport dropped
            }
        }
    };
    let current = {
        let mut peers = lock(&shared.peers);
        if peers.get(&peer).is_some_and(|p| p.conn_no == conn_no) {
            peers.remove(&peer);
            true
        } else {
            false
        }
    };
    if current {
        let _ = shared
            .events
            .send(TransportEvent::PeerGone { peer, reason })
            .await;
    }
}

fn read_failure(conn: &Connection, err: &str) -> GoneReason {
    if conn.close_reason().is_some() {
        GoneReason::Closed
    } else {
        GoneReason::Error(err.to_string())
    }
}

impl Transport for IrohTransport {
    fn local_peer(&self) -> PeerId {
        self.shared.local
    }

    fn dial_info(&self) -> DialInfo {
        let direct = if self.relay_only {
            Vec::new()
        } else {
            self.endpoint.addr().ip_addrs().copied().collect()
        };
        DialInfo {
            peer: self.shared.local,
            addr: DialAddr {
                relay: self.relay_url.clone(),
                direct,
            }
            .encode(),
        }
    }

    fn max_frame(&self) -> usize {
        self.shared.max_frame
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            reliable: true,
            streams: true,
            hides_ip: false,
            typical_rtt_ms: 50,
        }
    }

    fn connect(&mut self, to: &DialInfo) -> Result<(), TransportError> {
        if to.peer == self.shared.local {
            return Err(TransportError::BadDialInfo("cannot dial ourselves".into()));
        }
        let addr = DialAddr::decode(&to.addr)
            .map_err(|e| TransportError::BadDialInfo(e.to_string()))?
            .to_endpoint_addr(&to.peer)?;
        if lock(&self.shared.peers).contains_key(&to.peer) {
            return Ok(());
        }
        {
            let mut dialing = lock(&self.shared.dialing);
            if dialing.contains_key(&to.peer) {
                return Ok(());
            }
            dialing.insert(to.peer, None);
        }
        let endpoint = self.endpoint.clone();
        let shared = self.shared.clone();
        let peer = to.peer;
        let task = self.rt.spawn(async move {
            let result = tokio::time::timeout(CONNECT_TIMEOUT, endpoint.connect(addr, ALPN)).await;
            if lock(&shared.dialing).remove(&peer).is_none() {
                // Cancelled by `disconnect` or `shutdown` meanwhile.
                if let Ok(Ok(conn)) = result {
                    conn.close(VarInt::from_u32(CLOSE_BYE), b"bye");
                }
                return;
            }
            let reason = match result {
                Ok(Ok(conn)) if peer_of(&conn) == peer => {
                    attach(shared, conn, true).await;
                    return;
                }
                Ok(Ok(conn)) => {
                    conn.close(VarInt::from_u32(CLOSE_BYE), b"wrong identity");
                    GoneReason::WrongIdentity
                }
                Ok(Err(e)) => GoneReason::Error(e.to_string()),
                Err(_) => GoneReason::Unreachable,
            };
            let _ = shared
                .events
                .send(TransportEvent::PeerGone { peer, reason })
                .await;
        });
        if let Some(slot) = lock(&self.shared.dialing).get_mut(&peer) {
            *slot = Some(task.abort_handle());
        }
        Ok(())
    }

    fn send(&mut self, to: &PeerId, frame: Frame) -> Result<(), TransportError> {
        check_frame(&frame, self.shared.max_frame)?;
        let peers = lock(&self.shared.peers);
        let Some(p) = peers.get(to) else {
            return Err(TransportError::NotConnected(*to));
        };
        p.out.try_send(frame).map_err(|e| match e {
            mpsc::error::TrySendError::Full(_) => TransportError::Other("send queue full".into()),
            mpsc::error::TrySendError::Closed(_) => TransportError::NotConnected(*to),
        })
    }

    fn room(&self, to: &PeerId) -> usize {
        let peers = lock(&self.shared.peers);
        peers.get(to).map_or(0, |p| p.out.capacity())
    }

    fn disconnect(&mut self, peer: &PeerId) {
        // A dial still in progress is cancelled too: nothing connects
        // after the caller said to stop.
        if let Some(Some(task)) = lock(&self.shared.dialing).remove(peer) {
            task.abort();
        }
        let removed = lock(&self.shared.peers).remove(peer);
        if let Some(p) = removed {
            p.conn.close(VarInt::from_u32(CLOSE_BYE), b"bye");
            let _ = self.shared.events.try_send(TransportEvent::PeerGone {
                peer: *peer,
                reason: GoneReason::Closed,
            });
        }
    }

    fn poll_event(&mut self) -> Option<TransportEvent> {
        self.events.try_recv().ok()
    }
}

// ---------------------------------------------------------------------------
// The community relay
// ---------------------------------------------------------------------------

/// An Iroh relay run inside the community server process (§12): members
/// that cannot reach each other directly relay through the server they
/// already trust with ciphertext, never through third-party relays.
///
/// It serves plain HTTP on the given address. See `docs/poc/spike-2.md`
/// for why (no certificates) and what that exposes. Who may use it, and
/// for how much, is the [`gate`]'s business: the relay itself listens on
/// this computer only.
pub struct CommunityRelay {
    /// `None` once it is shut down.
    server: Option<iroh_relay::server::Server>,
    /// Every URL it answers to.
    urls: Vec<String>,
    addr: SocketAddr,
    gate: Arc<Gate>,
    serving: JoinHandle<()>,
}

impl fmt::Debug for CommunityRelay {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CommunityRelay")
            .field("url", &self.url())
            .finish_non_exhaustive()
    }
}

impl Drop for CommunityRelay {
    fn drop(&mut self) {
        self.serving.abort();
    }
}

/// The URLs a relay answers to, as it needs them.
fn signed(urls: &[String]) -> Result<iroh_relay::server::RelayUrls, IrohError> {
    let parsed = urls
        .iter()
        .map(|u| {
            u.parse::<RelayUrl>()
                .map_err(|e| IrohError::BadRelayUrl(e.to_string()))
        })
        .collect::<Result<Vec<_>, _>>()?;
    iroh_relay::server::RelayUrls::new(parsed).map_err(|e| IrohError::BadRelayUrl(e.to_string()))
}

impl CommunityRelay {
    /// Starts a relay listening on `bind` (port 0 picks one). Must be
    /// called inside a Tokio runtime.
    pub async fn spawn(bind: SocketAddr, rules: RelayRules) -> Result<CommunityRelay, IrohError> {
        Self::spawn_with_urls(bind, rules, |addr| vec![format!("http://{addr}")]).await
    }

    /// Starts a relay listening on `bind`, reachable at the URLs `urls`
    /// returns for the bound address (say the LAN address and a mapped
    /// public one, when `bind` is `0.0.0.0`). Clients sign the URL they
    /// dial, and the relay accepts only these, so every URL that goes in an
    /// invite must be listed. The first one is [`CommunityRelay::url`].
    pub async fn spawn_with_urls(
        bind: SocketAddr,
        rules: RelayRules,
        urls: impl FnOnce(SocketAddr) -> Vec<String>,
    ) -> Result<CommunityRelay, IrohError> {
        let relay_err = |e: &dyn fmt::Display| IrohError::Relay(e.to_string());
        let listener = tokio::net::TcpListener::bind(bind)
            .await
            .map_err(|e| match e.kind() {
                std::io::ErrorKind::AddrInUse => IrohError::PortInUse(e.to_string()),
                _ => relay_err(&e),
            })?;
        let addr = listener.local_addr().map_err(|e| relay_err(&e))?;
        let urls = urls(addr);
        if urls.is_empty() {
            return Err(IrohError::BadRelayUrl("no relay URL given".into()));
        }
        let gate = Arc::new(Gate::new(rules));
        let (server, port) = Self::behind(&gate, &urls).await?;
        let serving = tokio::spawn(gate::serve(gate.clone(), listener, port));
        Ok(CommunityRelay {
            server: Some(server),
            urls,
            addr,
            gate,
            serving,
        })
    }

    /// The relay itself, behind the gate, and its port.
    async fn behind(
        gate: &Arc<Gate>,
        urls: &[String],
    ) -> Result<(iroh_relay::server::Server, u16), IrohError> {
        let relay_err = |e: &dyn fmt::Display| IrohError::Relay(e.to_string());
        let inner = gate::inner_listener().map_err(|e| relay_err(&e))?;
        let port = inner.local_addr().map_err(|e| relay_err(&e))?.port();
        let mut relay = iroh_relay::server::RelayConfig::from_http_listener(inner)
            .map_err(|e| relay_err(&e))?;
        relay.relay_urls = Some(signed(urls)?);
        relay.access = Arc::new(gate::Hook(gate.clone()));
        let mut config = iroh_relay::server::ServerConfig::default();
        config.relay = Some(relay);
        let server = iroh_relay::server::Server::spawn(config)
            .await
            .map_err(|e| relay_err(&e))?;
        Ok((server, port))
    }

    /// Answers to `urls` as well from now on: this computer has a new
    /// address. (A client signs the URL it dialled, and the relay takes only
    /// those it knows.) Nobody who is on it notices.
    pub fn answer_to(&mut self, urls: &[String]) -> Result<(), IrohError> {
        let new = urls.iter().filter(|u| !self.urls.contains(u));
        let all: Vec<String> = self.urls.iter().chain(new).cloned().collect();
        let service = self.server.as_ref().and_then(|s| s.relay_service());
        if let Some(service) = service.filter(|_| all.len() > self.urls.len()) {
            service.set_relay_urls(signed(&all)?);
            self.urls = all;
        }
        Ok(())
    }

    /// The URL members put in their relay map (it goes in invites).
    pub fn url(&self) -> &str {
        self.urls.first().map_or("", String::as_str)
    }

    /// The address it listens on.
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// Says who the members are now, by endpoint ([`Gate::set_members`]).
    pub fn set_members(&self, members: HashSet<PeerId>) {
        self.gate.set_members(members);
    }

    /// Stops the relay.
    pub async fn shutdown(mut self) {
        self.serving.abort();
        // The port is free once the task is gone.
        let _ = (&mut self.serving).await;
        if let Some(server) = self.server.take() {
            let _ = server.shutdown().await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Only a port that is taken is worth another try.
    #[tokio::test]
    async fn a_taken_port_is_told_from_other_trouble() {
        let bind = |n: u8, at: SocketAddr| {
            let mut cfg = IrohConfig::new([n; 32], None);
            cfg.bind = vec![at];
            IrohTransport::bind(cfg)
        };
        let taken = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let e = bind(1, taken.local_addr().unwrap()).await.err();
        assert!(matches!(e, Some(IrohError::PortInUse(_))), "{e:?}");
        let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let rules = RelayRules::Community {
            server: PeerId([1; 32]),
        };
        let relay = CommunityRelay::spawn(taken.local_addr().unwrap(), rules);
        let e = relay.await.err();
        assert!(matches!(e, Some(IrohError::PortInUse(_))), "{e:?}");
        // An address that no computer has (it is for examples in books).
        let e = bind(2, "192.0.2.1:0".parse().unwrap()).await.err();
        assert!(matches!(e, Some(IrohError::Bind(_))), "{e:?}");
    }

    #[test]
    fn only_a_plain_web_address_is_a_relay() {
        for yes in [
            "http://127.0.0.1:3340",
            "http://192.168.1.4:3340/",
            "https://relay.example",
            "http://[2001:db8::1]:3340",
        ] {
            assert!(is_relay_url(yes), "{yes}");
        }
        for no in [
            "",
            "x",
            "ws://192.168.1.1",
            "file:///etc/passwd",
            "http://",
            "http://u@192.168.1.1",
            "http://u:p@192.168.1.1",
            "http://192.168.1.1/reboot",
            "http://192.168.1.1/?a",
            "http://192.168.1.1/#a",
            "192.168.1.1:3340",
        ] {
            assert!(!is_relay_url(no), "{no}");
        }
    }

    #[test]
    fn dial_addr_round_trips_and_is_strict() {
        let a = DialAddr {
            relay: Some("http://127.0.0.1:3340".into()),
            direct: vec![
                "127.0.0.1:5000".parse().unwrap(),
                "[::1]:5001".parse().unwrap(),
            ],
        };
        assert_eq!(DialAddr::decode(&a.encode()).unwrap(), a);
        let none = DialAddr::default();
        assert_eq!(DialAddr::decode(&none.encode()).unwrap(), none);
        assert!(DialAddr::decode(b"\x00").is_err());
        let mut bad = a.encode();
        bad[1] = 2; // version 2
        assert!(DialAddr::decode(&bad).is_err());
    }
}
