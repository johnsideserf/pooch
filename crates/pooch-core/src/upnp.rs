//! Asks the home router over UPnP to let people in, always at the same
//! public ports, and asks it again and again where it is.
//!
//! `portmapper` does this too, but takes other public ports at each start,
//! and hears of a new public address only when it renews, after an hour.
//! Friends outside know nothing but that address and those ports. Only the
//! local router is contacted.

use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4};
use std::time::Duration;

use igd_next::aio::Gateway;
use igd_next::aio::tokio::{Tokio, search_gateway};
use igd_next::{AddPortError, PortMappingProtocol, SearchOptions};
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
/// After this many looks without an answer, what it agreed to counts no more.
const PATIENCE: u32 = 3;
/// How many of the router's entries are looked through for our own.
const MOST_ENTRIES: u32 = 64;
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
    pub async fn close(self) {
        let _ = self.close.send(());
        let _ = tokio::time::timeout(GIVE_BACK, self.task).await;
    }
}

const RELAY: usize = 0;
const SERVER: usize = 1;

struct Keeper {
    wanted: Wanted,
    stand_in: Option<StandIn>,
    gateway: Option<Gateway<Tokio>>,
    /// The public ports: the relay's and the server's.
    open: [Option<u16>; 2],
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
        let to = |which: usize| Some(SocketAddrV4::new(self.at?, self.open[which]?));
        Found {
            udp: to(SERVER),
            tcp: to(RELAY),
            answered: self.answered,
            tried: true,
        }
    }

    async fn look(&mut self) {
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
            self.from = from;
            for which in [SERVER, RELAY] {
                self.open[which] = self.opened(which).await;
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

    async fn search(&self) -> Option<Gateway<Tokio>> {
        let mut how = SearchOptions::default();
        how.timeout = Some(SEARCH);
        if let Some(s) = &self.stand_in {
            how.broadcast_address = s.at;
            how.allowed_gateway_ips = vec![s.at.ip()];
        }
        search_gateway(how).await.ok()
    }

    /// Asks for one port, and says which public one it is.
    async fn opened(&self, which: usize) -> Option<u16> {
        let gateway = self.gateway.as_ref()?;
        let (protocol, inside, before) = self.side(which);
        // The one of last time, which people know, the one we have, or the
        // same as here.
        for public in [before, self.open[which], Some(inside)] {
            let Some(public) = public else { continue };
            match self.add(gateway, which, public, LEASE).await {
                Ok(()) => return Some(public),
                // Perhaps by ourselves, when this computer had another
                // address: then it leads nowhere now.
                Err(AddPortError::PortInUse) if self.is_ours(gateway, which, public).await => {
                    let _ = gateway.remove_port(protocol, public).await;
                    if self.add(gateway, which, public, LEASE).await.is_ok() {
                        return Some(public);
                    }
                }
                Err(_) => {}
            }
        }
        let here = SocketAddr::new(self.here(gateway), inside);
        let name = &self.wanted.name;
        let any = gateway.add_any_port(protocol, here, LEASE, name).await;
        any.ok().filter(|p| *p != 0)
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

    async fn is_ours(&self, gateway: &Gateway<Tokio>, which: usize, public: u16) -> bool {
        let (protocol, inside, _) = self.side(which);
        for n in 0..MOST_ENTRIES {
            let Ok(e) = gateway.get_generic_port_mapping_entry(n).await else {
                return false;
            };
            if e.external_port == public && e.protocol == protocol {
                return e.internal_port == inside && e.port_mapping_description == self.wanted.name;
            }
        }
        false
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
        let Some(gateway) = self.gateway.as_ref().filter(|_| give_back) else {
            return;
        };
        for which in [RELAY, SERVER] {
            if let Some(public) = self.open[which] {
                let _ = gateway.remove_port(self.side(which).0, public).await;
            }
        }
    }
}
