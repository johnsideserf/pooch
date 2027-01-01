//! Who may use the community's relay, and for how much.
//!
//! A relay without rules carries anybody's traffic: whoever finds the
//! address can send anything between two computers of theirs through the
//! host's home connection. Members and the server need it without limits.
//! But somebody who is joining, or linking a new device, isn't known yet,
//! and needs it too. So there are two kinds of users:
//!
//! - **Members**: endpoints that signed in to the server as a current
//!   member's device ([`Gate::set_members`]), and the server itself. No
//!   limits.
//! - **Guests**: everyone else. Enough to join or to pair two devices, and
//!   of little use for anything more: [`GUESTS`] at once, a trickle each
//!   and together, and [`GUEST_TIME`] at a stretch. A guest who signs in
//!   becomes a member on the spot. A member who is removed or banned
//!   becomes a guest with [`PARTING`] left, to hear why.
//!
//! `iroh-relay` can refuse a connection by endpoint ID, but it has one
//! speed limit for everybody. So the relay itself listens on this computer
//! only, and the public port belongs to the gate, which passes the bytes
//! on. It marks the first request of each connection (a random header),
//! by which the relay's access hook tells the connections apart; one
//! without a mark didn't come through the gate and is refused.
//!
//! What this can't do: a relay sees who sends, not what for. Two strangers
//! can still pass a trickle for a quarter of an hour, and a member could
//! relay for a friend.

use std::collections::{HashMap, HashSet};
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use iroh_relay::server::{Access, AccessControl, ClientRequest, ConnectionId};
use pooch_transport::PeerId;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Semaphore, watch};
use tokio::task::JoinSet;
use tokio::time::Instant;

/// Guests on the relay at once.
pub const GUESTS: usize = 32;
/// How long an endpoint can be a guest at a stretch. (Pairing two devices
/// waits up to ten minutes for the second one.)
pub const GUEST_TIME: Duration = Duration::from_secs(15 * 60);
/// How long it then stays away before it can be one again.
pub const GUEST_REST: Duration = Duration::from_secs(2 * 60);
/// What a member who was removed has left.
pub const PARTING: Duration = Duration::from_secs(30);
/// What a guest may send: this much at once, then this much a second. A
/// join takes a few tens of kilobytes.
const GUEST_RATE: Rate = Rate {
    burst: 256 * 1024,
    per_sec: 32 * 1024,
};
/// What all guests together may send.
const GUESTS_RATE: Rate = Rate {
    burst: 1024 * 1024,
    per_sec: 128 * 1024,
};
/// What each connection may send to a relay open to everyone.
const OPEN_RATE: Rate = Rate {
    burst: 8 * 1024 * 1024,
    per_sec: 2 * 1024 * 1024,
};
/// Connections at once, of any kind.
const CONNECTIONS: usize = 512;
/// How long a connection can stay without saying who it is. (The request
/// for the time a round trip takes never does.)
const NAMELESS: Duration = Duration::from_secs(30);
/// How long a guest waits for a place before being refused. (After the
/// host restarts, everyone comes back at once and is a guest for a
/// moment.)
const PLACE_WAIT: Duration = Duration::from_secs(5);
/// The largest request head passed on.
const MAX_HEAD: usize = 16 * 1024;
/// The header that says which connection a request came in on.
const MARK: &str = "x-pooch-connection";
/// Endpoints remembered as having been guests.
const REMEMBERED: usize = 4096;

/// Who may use a relay.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RelayRules {
    /// The community's own relay: this server and whoever it lets in have
    /// it to themselves, and guests get a little.
    Community {
        /// The community server's endpoint.
        server: PeerId,
    },
    /// Everyone who knows the address (a member's backup relay, which
    /// knows no member list). Only the speed per connection and the number
    /// of connections are limited.
    Open,
}

// ---------------------------------------------------------------------------
// Speed
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
struct Rate {
    burst: u32,
    per_sec: u32,
}

/// A bucket of bytes that fills up again.
#[derive(Debug)]
struct Bucket {
    rate: Rate,
    left: f64,
    at: Instant,
}

impl Bucket {
    fn new(rate: Rate, now: Instant) -> Bucket {
        Bucket {
            rate,
            left: f64::from(rate.burst),
            at: now,
        }
    }

    /// Takes `n` bytes, on credit if need be; returns how long to wait
    /// until they are paid for.
    fn take(&mut self, n: usize, now: Instant) -> Duration {
        let per_sec = f64::from(self.rate.per_sec);
        let gained = now.saturating_duration_since(self.at).as_secs_f64() * per_sec;
        self.at = now;
        self.left = (self.left + gained).min(f64::from(self.rate.burst));
        self.left -= f64::from(u32::try_from(n).unwrap_or(u32::MAX));
        if self.left >= 0.0 {
            Duration::ZERO
        } else {
            Duration::from_secs_f64(-self.left / per_sec)
        }
    }
}

// ---------------------------------------------------------------------------
// Who is who
// ---------------------------------------------------------------------------

/// What a connection may do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Standing {
    /// It hasn't said who it is.
    Nameless,
    /// Until then.
    Guest(Instant),
    Member,
    /// On a relay open to everyone.
    Open,
}

#[derive(Debug)]
struct Conn {
    standing: watch::Sender<Standing>,
    who: Option<PeerId>,
}

#[derive(Debug, Default)]
struct State {
    members: HashSet<PeerId>,
    /// By mark.
    conns: HashMap<String, Conn>,
    /// Until when an endpoint is, or was, a guest.
    guests_until: HashMap<PeerId, Instant>,
}

impl State {
    fn guests(&self) -> usize {
        let is_guest = |c: &&Conn| matches!(*c.standing.borrow(), Standing::Guest(_));
        self.conns.values().filter(is_guest).count()
    }

    /// Until when `who` can be a guest from `now` on, if it can.
    fn admit_guest(&mut self, who: PeerId, now: Instant) -> Option<Instant> {
        if let Some(until) = self.guests_until.get(&who) {
            if now < *until {
                return Some(*until);
            }
            if now < *until + GUEST_REST {
                return None;
            }
        }
        if self.guests_until.len() >= REMEMBERED {
            self.guests_until
                .retain(|_, until| now < *until + GUEST_REST);
            if self.guests_until.len() >= REMEMBERED {
                return None;
            }
        }
        let until = now + GUEST_TIME;
        self.guests_until.insert(who, until);
        Some(until)
    }
}

/// The relay's doorkeeper. See the module's words.
#[derive(Debug)]
pub struct Gate {
    rules: RelayRules,
    state: Mutex<State>,
    all_guests: Mutex<Bucket>,
}

impl Gate {
    pub(crate) fn new(rules: RelayRules) -> Gate {
        Gate {
            rules,
            state: Mutex::default(),
            all_guests: Mutex::new(Bucket::new(GUESTS_RATE, Instant::now())),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        super::lock(&self.state)
    }

    /// Says who the members are now, by endpoint. Whoever is new among
    /// them loses the limits at once, whoever is gone gets them.
    pub fn set_members(&self, members: HashSet<PeerId>) {
        let now = Instant::now();
        let mut s = self.state();
        for gone in s.members.difference(&members).copied().collect::<Vec<_>>() {
            s.guests_until.insert(gone, now + PARTING);
        }
        for m in &members {
            s.guests_until.remove(m);
        }
        for c in s.conns.values() {
            let Some(who) = c.who else { continue };
            let standing = if members.contains(&who) || self.is_server(&who) {
                Standing::Member
            } else {
                match s.guests_until.get(&who) {
                    Some(until) => Standing::Guest(*until),
                    None => continue,
                }
            };
            c.standing.send_if_modified(|old| {
                let changed = *old != standing;
                *old = standing;
                changed
            });
        }
        s.members = members;
    }

    fn is_server(&self, who: &PeerId) -> bool {
        matches!(self.rules, RelayRules::Community { server } if server == *who)
    }

    /// What the connection with this mark may do as `who`; `None` if there
    /// is no place for another guest just now.
    fn decide(&self, mark: &str, who: PeerId) -> Option<Result<(), &'static str>> {
        let mut s = self.state();
        let standing = if self.rules == RelayRules::Open {
            Standing::Open
        } else if s.members.contains(&who) || self.is_server(&who) {
            Standing::Member
        } else if s.guests() >= GUESTS {
            return None;
        } else {
            match s.admit_guest(who, Instant::now()) {
                Some(until) => Standing::Guest(until),
                None => {
                    return Some(Err(
                        "Only the community's members can stay on this relay. Try again in a few minutes.",
                    ));
                }
            }
        };
        let Some(c) = s.conns.get_mut(mark) else {
            return Some(Err("This relay is reached by another address."));
        };
        c.who = Some(who);
        c.standing.send_replace(standing);
        Some(Ok(()))
    }
}

/// The hook `iroh-relay` asks. (A wrapper, because the gate itself is
/// shared.)
#[derive(Debug)]
pub(crate) struct Hook(pub(crate) Arc<Gate>);

impl AccessControl for Hook {
    async fn on_connect(&self, request: &ClientRequest) -> Access {
        let mark = request.headers().get(MARK).and_then(|m| m.to_str().ok());
        let mark = mark.unwrap_or_default().to_string();
        let who = PeerId(*request.endpoint_id().as_bytes());
        let give_up = Instant::now() + PLACE_WAIT;
        loop {
            match self.0.decide(&mark, who) {
                Some(Ok(())) => return Access::Allow,
                Some(Err(why)) => {
                    return Access::Deny {
                        reason: Some(why.into()),
                    };
                }
                None if Instant::now() >= give_up => {
                    return Access::Deny {
                        reason: Some("Too many are joining at once. Try again.".into()),
                    };
                }
                None => tokio::time::sleep(Duration::from_millis(100)).await,
            }
        }
    }

    // The gate sees the connection close itself.
    fn on_disconnect(&self, _: iroh::EndpointId, _: ConnectionId) {}
}

// ---------------------------------------------------------------------------
// Passing it on
// ---------------------------------------------------------------------------

/// Takes connections on `listener` and passes them on to the relay on this
/// computer's port `to` names at that moment. Dropping the future closes all
/// of them.
pub(crate) async fn serve(gate: Arc<Gate>, listener: TcpListener, to: Arc<AtomicU16>) {
    let places = Arc::new(Semaphore::new(CONNECTIONS));
    let mut open = JoinSet::new();
    loop {
        tokio::select! {
            Some(_) = open.join_next() => {}
            r = listener.accept() => {
                let Ok((stream, _)) = r else {
                    // Out of file handles, say.
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    continue;
                };
                let Ok(place) = places.clone().try_acquire_owned() else {
                    continue;
                };
                let gate = gate.clone();
                let port = to.load(Ordering::Relaxed);
                open.spawn(async move {
                    pass(&gate, stream, port).await;
                    drop(place);
                });
            }
        }
    }
}

/// Forgets a connection when it is over, however that happens.
struct Listed<'a> {
    gate: &'a Gate,
    mark: String,
}

impl Drop for Listed<'_> {
    fn drop(&mut self) {
        self.gate.state().conns.remove(&self.mark);
    }
}

/// `head` with our mark, and without anybody else's.
fn marked(head: &[u8], mark: &str) -> Option<Vec<u8>> {
    let text = std::str::from_utf8(head).ok()?;
    let mut lines = text.split("\r\n");
    let mut out = format!("{}\r\n{MARK}: {mark}\r\n", lines.next()?);
    for l in lines {
        let name = l.split(':').next().unwrap_or_default();
        if l.is_empty() || name.trim().eq_ignore_ascii_case(MARK) {
            continue;
        }
        out.push_str(l);
        out.push_str("\r\n");
    }
    out.push_str("\r\n");
    Some(out.into_bytes())
}

/// Reads up to the end of the request's head; returns it and what came
/// after it.
async fn read_head(from: &mut TcpStream) -> Option<(Vec<u8>, Vec<u8>)> {
    let mut buf = Vec::new();
    loop {
        let mut chunk = [0u8; 2048];
        let n = from.read(&mut chunk).await.ok().filter(|n| *n > 0)?;
        buf.extend_from_slice(&chunk[..n]);
        if let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let rest = buf.split_off(end + 4);
            return Some((buf, rest));
        }
        if buf.len() > MAX_HEAD {
            return None;
        }
    }
}

async fn pass(gate: &Gate, mut client: TcpStream, port: u16) {
    let began = Instant::now();
    let head = tokio::time::timeout(NAMELESS, read_head(&mut client)).await;
    let Ok(Some((head, rest))) = head else {
        return;
    };
    let mark: String = {
        use std::fmt::Write;
        let id = iroh::SecretKey::generate().to_bytes();
        id[..16].iter().fold(String::new(), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        })
    };
    let Some(head) = marked(&head, &mark) else {
        return;
    };
    let (tx, standing) = watch::channel(Standing::Nameless);
    let conn = Conn {
        standing: tx,
        who: None,
    };
    gate.state().conns.insert(mark.clone(), conn);
    let _listed = Listed { gate, mark };
    let Ok(mut relay) = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).await else {
        return;
    };
    let _ = (client.set_nodelay(true), relay.set_nodelay(true));
    if relay.write_all(&head).await.is_err() || relay.write_all(&rest).await.is_err() {
        return;
    }
    let (from_client, to_client) = client.into_split();
    let (from_relay, to_relay) = relay.into_split();
    let up = limited(gate, from_client, to_relay, standing.clone());
    // Everything on its way down was sent up by somebody, within limits.
    let down = copy(from_relay, to_client);
    // Whichever side ends first ends it.
    tokio::select! {
        _ = up => {}
        _ = down => {}
        _ = time_is_up(began, standing) => {}
    }
}

/// Returns when the connection's time is over.
async fn time_is_up(began: Instant, mut standing: watch::Receiver<Standing>) {
    loop {
        let until = match *standing.borrow_and_update() {
            Standing::Nameless => Some(began + NAMELESS),
            Standing::Guest(until) => Some(until),
            Standing::Member | Standing::Open => None,
        };
        let over = async {
            match until {
                Some(t) => tokio::time::sleep_until(t).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            _ = over => return,
            r = standing.changed() => if r.is_err() { return },
        }
    }
}

async fn copy(mut from: OwnedReadHalf, mut to: OwnedWriteHalf) {
    let mut buf = vec![0u8; 16 * 1024];
    while let Ok(n) = from.read(&mut buf).await {
        if n == 0 || to.write_all(&buf[..n]).await.is_err() {
            return;
        }
    }
}

/// [`copy`] at the speed the connection may have at that moment.
async fn limited(
    gate: &Gate,
    mut from: OwnedReadHalf,
    mut to: OwnedWriteHalf,
    standing: watch::Receiver<Standing>,
) {
    let now = Instant::now();
    let mut own = Bucket::new(GUEST_RATE, now);
    let mut open = Bucket::new(OPEN_RATE, now);
    let mut buf = vec![0u8; 16 * 1024];
    while let Ok(n) = from.read(&mut buf).await {
        if n == 0 {
            return;
        }
        let now = Instant::now();
        let is = *standing.borrow();
        let wait = match is {
            Standing::Member => Duration::ZERO,
            Standing::Open => open.take(n, now),
            Standing::Nameless | Standing::Guest(_) => {
                let all = super::lock(&gate.all_guests).take(n, now);
                own.take(n, now).max(all)
            }
        };
        if !wait.is_zero() {
            // Not longer than it is limited: a guest may be let in.
            let mut standing = standing.clone();
            tokio::select! {
                _ = tokio::time::sleep(wait) => {}
                _ = standing.wait_for(|s| *s == Standing::Member) => {}
            }
        }
        if to.write_all(&buf[..n]).await.is_err() {
            return;
        }
    }
}

/// Binds the relay's own port, on this computer only.
pub(crate) fn inner_listener() -> std::io::Result<std::net::TcpListener> {
    std::net::TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    const SERVER: PeerId = PeerId([1; 32]);

    fn peer(n: u8) -> PeerId {
        PeerId([n; 32])
    }

    fn community() -> Gate {
        Gate::new(RelayRules::Community { server: SERVER })
    }

    /// A connection comes in and says it is `who`.
    fn arrive(g: &Gate, mark: &str, who: PeerId) -> Option<Result<(), &'static str>> {
        let conn = Conn {
            standing: watch::channel(Standing::Nameless).0,
            who: None,
        };
        g.state().conns.insert(mark.into(), conn);
        g.decide(mark, who)
    }

    fn standing(g: &Gate, mark: &str) -> Standing {
        *g.state().conns[mark].standing.borrow()
    }

    #[tokio::test(start_paused = true)]
    async fn a_stranger_is_a_guest_for_a_while_and_then_has_to_wait() {
        let g = community();
        let start = Instant::now();
        assert_eq!(arrive(&g, "a", peer(9)), Some(Ok(())));
        assert_eq!(standing(&g, "a"), Standing::Guest(start + GUEST_TIME));
        // Coming back doesn't start the clock again.
        tokio::time::advance(GUEST_TIME / 2).await;
        assert_eq!(arrive(&g, "b", peer(9)), Some(Ok(())));
        assert_eq!(standing(&g, "b"), Standing::Guest(start + GUEST_TIME));
        tokio::time::advance(GUEST_TIME / 2).await;
        assert!(matches!(arrive(&g, "c", peer(9)), Some(Err(_))));
        tokio::time::advance(GUEST_REST).await;
        assert_eq!(arrive(&g, "d", peer(9)), Some(Ok(())));
    }

    #[tokio::test(start_paused = true)]
    async fn members_and_the_server_have_no_limit_and_lose_it_when_removed() {
        let g = community();
        assert_eq!(arrive(&g, "server", SERVER), Some(Ok(())));
        assert_eq!(standing(&g, "server"), Standing::Member);
        assert_eq!(arrive(&g, "ann", peer(2)), Some(Ok(())));
        assert!(matches!(standing(&g, "ann"), Standing::Guest(_)));
        // She signs in.
        g.set_members([peer(2)].into());
        assert_eq!(standing(&g, "ann"), Standing::Member);
        // She is removed.
        g.set_members(HashSet::new());
        let left = Standing::Guest(Instant::now() + PARTING);
        assert_eq!(standing(&g, "ann"), left);
        assert_eq!(standing(&g, "server"), Standing::Member);
        tokio::time::advance(PARTING).await;
        assert!(matches!(arrive(&g, "again", peer(2)), Some(Err(_))));
        // Let in again, she is a member again.
        g.set_members([peer(2)].into());
        assert_eq!(arrive(&g, "back", peer(2)), Some(Ok(())));
        assert_eq!(standing(&g, "back"), Standing::Member);
    }

    #[tokio::test(start_paused = true)]
    async fn guests_never_take_a_members_place() {
        let g = community();
        g.set_members([peer(200)].into());
        for i in 0..GUESTS {
            let n = u8::try_from(i).unwrap() + 10;
            assert_eq!(arrive(&g, &format!("g{i}"), peer(n)), Some(Ok(())));
        }
        assert_eq!(arrive(&g, "late", peer(100)), None, "no place");
        assert_eq!(arrive(&g, "member", peer(200)), Some(Ok(())));
        // One of them signs in: that makes room.
        g.set_members([peer(200), peer(10)].into());
        assert_eq!(g.decide("late", peer(100)), Some(Ok(())));
    }

    #[test]
    fn a_connection_that_did_not_come_through_the_gate_is_refused() {
        let g = community();
        assert!(matches!(g.decide("", SERVER), Some(Err(_))));
        assert!(matches!(g.decide("made up", peer(3)), Some(Err(_))));
    }

    #[test]
    fn nobody_can_bring_a_mark_of_their_own() {
        let head = b"GET /relay HTTP/1.1\r\nHost: x\r\nX-Pooch-Connection: stolen\r\nx-pooch-connection : stolen\r\nUpgrade: websocket\r\n\r\n";
        let out = String::from_utf8(marked(head, "ours").unwrap()).unwrap();
        assert_eq!(
            out,
            "GET /relay HTTP/1.1\r\nx-pooch-connection: ours\r\nHost: x\r\nUpgrade: websocket\r\n\r\n"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_bucket_gives_a_burst_and_then_a_trickle() {
        let start = Instant::now();
        let mut b = Bucket::new(GUEST_RATE, start);
        assert_eq!(b.take(256 * 1024, start), Duration::ZERO);
        assert_eq!(b.take(32 * 1024, start), Duration::from_secs(1));
        // An hour later there is one burst, not an hour's worth.
        let later = start + Duration::from_secs(3600);
        assert_eq!(b.take(256 * 1024, later), Duration::ZERO);
        assert!(b.take(1024, later) > Duration::ZERO);
    }
}
