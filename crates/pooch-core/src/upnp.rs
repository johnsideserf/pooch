//! Asks the home router over UPnP to let people in, always at the same
//! public ports, and asks it again and again where it is.
//!
//! `portmapper` does this too, but takes other public ports at each start,
//! and hears of a new public address only when it renews, after an hour.
//! Friends outside know nothing but that address and those ports. Only the
//! local router is contacted.

use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::atomic::Ordering;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use igd_next::aio::Gateway;
use igd_next::aio::tokio::{Tokio, search_gateway};
use igd_next::{
    AddAnyPortError, AddPortError, GetGenericPortMappingEntryError, PortMappingEntry,
    PortMappingProtocol, RequestError, SearchOptions,
};
use tokio::sync::{oneshot, watch};
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::reach::StandIn;

/// How long the router keeps a port open without hearing of us (seconds).
/// Short, because an entry for an address that this computer had is in our
/// way until then, if the router lets nobody else remove it.
const LEASE: u32 = 15 * 60;
/// After this many looks both ports are asked for again, although the router
/// seems to be the same: it may have started anew.
const RENEW: u32 = 5;
/// How long a router has to answer a call to all.
const SEARCH: Duration = Duration::from_secs(2);
/// How long the gateway has to answer a call to it alone, before another
/// device counts.
const SEARCH_GATEWAY: Duration = Duration::from_secs(1);
/// Where UPnP's search is heard.
const SEARCH_PORT: u16 = 1900;
/// After this many looks without an answer, what it agreed to counts no more.
const PATIENCE: u32 = 3;
/// How many of the router's entries are looked through for our own.
const MOST_ENTRIES: u32 = 64;
/// How long looking for a port that was opened by hand may take.
const BY_HAND: Duration = Duration::from_secs(1);
/// How long giving the ports back may take.
const GIVE_BACK: Duration = Duration::from_secs(2);

/// What is asked for.
#[derive(Clone, Debug)]
pub(crate) struct Wanted {
    /// This computer's address on its network, if the way to the router
    /// doesn't say another one.
    pub here: Ipv4Addr,
    /// The relay's port (TCP) and the server's (UDP), on this computer.
    pub ports: (u16, u16),
    /// The public ports of last time, in the same order.
    pub public: Option<(u16, u16)>,
    /// How the router lists it. It tells our entries from others'.
    pub name: String,
}

/// What came of it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Found {
    pub udp: Option<SocketAddrV4>,
    pub tcp: Option<SocketAddrV4>,
    /// A router answered.
    pub answered: bool,
    /// It was tried at least once.
    pub tried: bool,
}

/// The one who asks. Dropping it leaves the ports open until their time is
/// over; [`Upnp::close`] gives them back.
#[derive(Debug)]
pub(crate) struct Upnp {
    found: watch::Receiver<Found>,
    close: oneshot::Sender<()>,
    task: JoinHandle<()>,
}

impl Upnp {
    pub fn ask(wanted: Wanted, every: Duration, stand_in: Option<StandIn>) -> Upnp {
        let (tx, found) = watch::channel(Found::default());
        let (close, mut closed) = oneshot::channel();
        let mut keeper = Keeper {
            wanted,
            stand_in,
            every,
            looked: None,
            gateway: None,
            open: [None, None],
            at: None,
            from: None,
            looks: 0,
            silent: 0,
            answered: false,
        };
        let task = tokio::spawn(async move {
            loop {
                // (A look that is given up halfway leaves a port open at
                // most until its time is over.)
                tokio::select! {
                    end = &mut closed => break keeper.end(end.is_ok()).await,
                    () = keeper.look() => {}
                }
                tx.send_if_modified(|f| {
                    let now = keeper.found();
                    let news = *f != now;
                    *f = now;
                    news
                });
                let next = Instant::now() + every;
                tokio::select! {
                    end = &mut closed => break keeper.end(end.is_ok()).await,
                    () = tokio::time::sleep_until(next) => {}
                }
            }
        });
        Upnp { found, close, task }
    }

    pub fn found(&self) -> Found {
        self.found.borrow().clone()
    }

    /// Gives the ports back, so that they don't stay open and are free for
    /// us next time, whatever address this computer has then.
    pub async fn close(mut self) {
        let _ = self.close.send(());
        // What isn't done by then mustn't go on: the next run may have the
        // same ports open.
        let done = tokio::time::timeout(GIVE_BACK, &mut self.task).await;
        if done.is_err() {
            self.task.abort();
        }
    }
}

const RELAY: usize = 0;
const SERVER: usize = 1;

/// A public port that leads to us.
#[derive(Clone, Copy, Debug)]
struct Open {
    public: u16,
    /// When the router last agreed.
    since: Duration,
    /// Somebody opened it in the router. We leave it alone.
    by_hand: bool,
}

/// What came of asking for a port.
enum Asked {
    Open(Open),
    /// The router said no.
    Refused,
    /// It said nothing that can be read.
    NoAnswer,
}

/// What the router's list says of a port.
enum Listed {
    As(PortMappingEntry),
    /// It isn't open.
    Not,
    /// The router shows no list.
    NoList,
    NoAnswer,
}

struct Keeper {
    wanted: Wanted,
    stand_in: Option<StandIn>,
    every: Duration,
    /// When the last look was, on the clock on the wall.
    looked: Option<Duration>,
    gateway: Option<Gateway<Tokio>>,
    /// The public ports: the relay's and the server's.
    open: [Option<Open>; 2],
    /// The router's public address.
    at: Option<Ipv4Addr>,
    /// The address here that the ports were last opened for.
    from: Option<IpAddr>,
    /// Since the ports were last asked for.
    looks: u32,
    silent: u32,
    answered: bool,
}

impl Keeper {
    fn found(&self) -> Found {
        let to = |which: usize| Some(SocketAddrV4::new(self.at?, self.open[which]?.public));
        Found {
            udp: to(SERVER),
            tcp: to(RELAY),
            answered: self.answered,
            tried: true,
        }
    }

    /// The time on the wall, which goes on while the computer sleeps.
    fn now(&self) -> Duration {
        let ahead = self
            .stand_in
            .as_ref()
            .map_or(0, |s| s.ahead.load(Ordering::SeqCst));
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        now.unwrap_or_default() + Duration::from_secs(ahead)
    }

    async fn look(&mut self) {
        let now = self.now();
        // Our own timers stand still while the computer sleeps, and the
        // router's don't. (A clock that was set back: who knows.)
        if let Some(last) = self.looked.replace(now)
            && !(last..=last + 2 * self.every).contains(&now)
        {
            self.looks = RENEW;
        }
        // The one that is known, or else whoever answers now: a router that
        // started anew may do its work at another address.
        let mut at = self.where_it_is().await;
        if at.is_none() {
            self.gateway = self.search().await;
            at = self.where_it_is().await;
        }
        let Some(at) = at else {
            self.answered |= self.gateway.is_some();
            self.gateway = None;
            self.silent += 1;
            // Whatever comes back may have forgotten us.
            self.looks = RENEW;
            if self.silent >= PATIENCE {
                self.at = None;
            }
            return;
        };
        self.answered = true;
        self.silent = 0;
        self.looks += 1;
        let missing = self.open.iter().any(Option::is_none);
        let from = self.gateway.as_ref().map(|g| self.here(g));
        let moved = self.at != Some(at) || self.from != from;
        if missing || moved || self.looks >= RENEW {
            self.looks = 0;
            let leads_here = self.from == from;
            self.from = from;
            for which in [SERVER, RELAY] {
                let before = self.open[which];
                let lasts = Duration::from_secs(LEASE.into());
                self.open[which] = match self.opened(which).await {
                    Asked::Open(o) => Some(o),
                    Asked::Refused => None,
                    // What it agreed to is good until its time is over.
                    Asked::NoAnswer => {
                        self.looks = RENEW;
                        before.filter(|o| leads_here && self.now() < o.since + lasts)
                    }
                };
                // One that we had in between. It would stay open, on some
                // routers for good.
                if let (Some(old), Some(new)) = (before, self.open[which])
                    && old.public != new.public
                    && self.still_ours(which, old).await
                {
                    self.close(which, old).await;
                }
            }
        }
        self.at = Some(at);
    }

    async fn where_it_is(&self) -> Option<Ipv4Addr> {
        match self.gateway.as_ref()?.get_external_ip().await {
            Ok(IpAddr::V4(ip)) => Some(ip),
            _ => None,
        }
    }

    /// The gateway, if it answers. Any device on the network can say that it
    /// is a router, and the first to answer isn't always the one. But in
    /// some homes it is another device that does this.
    async fn search(&self) -> Option<Gateway<Tokio>> {
        let (gateway, all) = match &self.stand_in {
            Some(s) => (s.gateway, Some(s.at)),
            None => {
                let g = netwatch::interfaces::HomeRouter::new();
                (g.map(|g| SocketAddr::new(g.gateway, SEARCH_PORT)), None)
            }
        };
        let ask = async |at: Option<SocketAddr>, wait| {
            let mut how = SearchOptions::default();
            how.timeout = Some(wait);
            if let Some(at) = at {
                how.broadcast_address = at;
            }
            // (Otherwise nobody on this computer counts as a router.)
            if let Some(s) = &self.stand_in {
                how.allowed_gateway_ips = vec![s.at.ip()];
            }
            search_gateway(how).await.ok()
        };
        // (Both at once, so that nobody waits longer for it.)
        let first = async {
            let g = ask(Some(gateway?), SEARCH_GATEWAY).await?;
            (Some(g.addr.ip()) == gateway.map(|g| g.ip())).then_some(g)
        };
        let any = ask(all, SEARCH);
        tokio::pin!(first, any);
        tokio::select! {
            biased;
            g = &mut first => match g {
                Some(g) => Some(g),
                None => any.await,
            },
            other = &mut any => first.await.or(other),
        }
    }

    /// The first of `ports` that somebody opened by hand for us.
    async fn by_hand(
        &self,
        gateway: &Gateway<Tokio>,
        which: usize,
        ports: [Option<u16>; 3],
    ) -> Option<u16> {
        let (protocol, inside, _) = self.side(which);
        let here = self.here(gateway).to_string();
        for n in 0..MOST_ENTRIES {
            let e = gateway.get_generic_port_mapping_entry(n).await.ok()?;
            if e.protocol == protocol
                && e.internal_port == inside
                && e.internal_client == here
                && e.enabled
                && e.port_mapping_description != self.wanted.name
                && ports.contains(&Some(e.external_port))
            {
                return Some(e.external_port);
            }
        }
        None
    }

    /// Asks for one port, and says which public one it is.
    async fn opened(&self, which: usize) -> Asked {
        let Some(gateway) = self.gateway.as_ref() else {
            return Asked::NoAnswer;
        };
        let (protocol, inside, before) = self.side(which);
        let open = |public, by_hand| {
            Asked::Open(Open {
                public,
                since: self.now(),
                by_hand,
            })
        };
        let had = self.open[which];
        let ports = [before, had.map(|o| o.public), Some(inside)];
        // (Ours are told from those by their name, and only looked for while
        // we have none.)
        if had.is_none_or(|o| o.by_hand) {
            let look = self.by_hand(gateway, which, ports);
            if let Ok(Some(public)) = tokio::time::timeout(BY_HAND, look).await {
                return open(public, true);
            }
        }
        // The one of last time, which people know, the one we have, or the
        // same as here.
        for public in ports.into_iter().flatten() {
            match self.add(gateway, which, public, LEASE).await {
                Ok(()) => return open(public, false),
                // Perhaps by ourselves, when this computer had another
                // address: then it leads nowhere now.
                Err(AddPortError::PortInUse) if self.is_ours(gateway, which, public).await => {
                    let _ = gateway.remove_port(protocol, public).await;
                    if self.add(gateway, which, public, LEASE).await.is_ok() {
                        return open(public, false);
                    }
                }
                // (It may have done it. Another port now would be one that
                // nobody knows.)
                Err(AddPortError::RequestError(e)) if !is_answer(&e) => return Asked::NoAnswer,
                Err(_) => {}
            }
        }
        let here = SocketAddr::new(self.here(gateway), inside);
        let name = &self.wanted.name;
        match gateway.add_any_port(protocol, here, LEASE, name).await {
            Ok(public) if public != 0 => open(public, false),
            Err(AddAnyPortError::RequestError(e)) if !is_answer(&e) => Asked::NoAnswer,
            _ => Asked::Refused,
        }
    }

    /// The address that the router knows this computer by. With a VPN, or
    /// with two networks at once, the system may prefer another one; and a
    /// careful router opens ports only for whoever asks.
    fn here(&self, gateway: &Gateway<Tokio>) -> IpAddr {
        let way = crate::reach::route_to(gateway.addr);
        way.filter(|_| self.stand_in.is_none())
            .unwrap_or(self.wanted.here.into())
    }

    async fn add(
        &self,
        gateway: &Gateway<Tokio>,
        which: usize,
        public: u16,
        lease: u32,
    ) -> Result<(), AddPortError> {
        let (protocol, inside, _) = self.side(which);
        let here = SocketAddr::new(self.here(gateway), inside);
        let name = &self.wanted.name;
        match gateway.add_port(protocol, public, here, lease, name).await {
            // (It knows no time limits. We give it back when we stop.)
            Err(AddPortError::OnlyPermanentLeasesSupported) => {
                gateway.add_port(protocol, public, here, 0, name).await
            }
            other => other,
        }
    }

    async fn listed(&self, gateway: &Gateway<Tokio>, which: usize, public: u16) -> Listed {
        let (protocol, _, _) = self.side(which);
        for n in 0..MOST_ENTRIES {
            use GetGenericPortMappingEntryError as E;
            match gateway.get_generic_port_mapping_entry(n).await {
                Ok(e) if e.external_port == public && e.protocol == protocol => {
                    return Listed::As(e);
                }
                Ok(_) => {}
                Err(E::SpecifiedArrayIndexInvalid) => return Listed::Not,
                Err(E::RequestError(e)) if !is_answer(&e) => return Listed::NoAnswer,
                Err(_) => return if n == 0 { Listed::NoList } else { Listed::Not },
            }
        }
        Listed::NoList
    }

    fn is_our_entry(&self, which: usize, e: &PortMappingEntry) -> bool {
        e.internal_port == self.side(which).1 && e.port_mapping_description == self.wanted.name
    }

    async fn is_ours(&self, gateway: &Gateway<Tokio>, which: usize, public: u16) -> bool {
        matches!(self.listed(gateway, which, public).await, Listed::As(e) if self.is_our_entry(which, &e))
    }

    /// Whether `open` is still a port that we opened. Its time may have been
    /// over, and then the router may have given it to somebody else.
    async fn still_ours(&self, which: usize, open: Open) -> bool {
        let Some(gateway) = self.gateway.as_ref().filter(|_| !open.by_hand) else {
            return false;
        };
        match self.listed(gateway, which, open.public).await {
            Listed::As(e) => self.is_our_entry(which, &e),
            // (We opened it, and nothing speaks against that.)
            Listed::NoList => true,
            Listed::Not | Listed::NoAnswer => false,
        }
    }

    async fn close(&self, which: usize, open: Open) {
        if let Some(gateway) = &self.gateway {
            let _ = gateway.remove_port(self.side(which).0, open.public).await;
        }
    }

    /// The protocol, the port here and the public port of last time.
    fn side(&self, which: usize) -> (PortMappingProtocol, u16, Option<u16>) {
        let w = &self.wanted;
        if which == RELAY {
            (PortMappingProtocol::TCP, w.ports.0, w.public.map(|p| p.0))
        } else {
            (PortMappingProtocol::UDP, w.ports.1, w.public.map(|p| p.1))
        }
    }

    async fn end(&self, give_back: bool) {
        if !give_back {
            return;
        }
        let ours = async |which: usize| match self.open[which] {
            Some(open) if self.still_ours(which, open).await => Some(open),
            _ => None,
        };
        let close = async |which: usize, open: Option<Open>| {
            if let Some(open) = open {
                self.close(which, open).await;
            }
        };
        // Both at the same time, because a slow router has little. (But
        // closing one moves the others up in the router's list, so nothing
        // is closed while that is read.)
        let (relay, server) = tokio::join!(ours(RELAY), ours(SERVER));
        tokio::join!(close(RELAY, relay), close(SERVER, server));
    }
}

/// The router said something, and be it an error.
fn is_answer(e: &RequestError) -> bool {
    matches!(
        e,
        RequestError::ErrorCode(..) | RequestError::UnsupportedAction(_)
    )
}
