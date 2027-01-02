//! Can people reach this host? The ladder from design-decisions §4.
//!
//! 1. **Port mapping** on the home router (UPnP IGD, NAT-PMP, PCP via the
//!    `portmapper` crate). Two mappings are asked for: the server's QUIC
//!    port (UDP) and the community relay's port (TCP). Only the local
//!    router is contacted: NAT-PMP and PCP go to the default gateway's
//!    address; UPnP finds the router by SSDP multicast on the LAN.
//! 2. A **backup relay** run by a member on a reachable machine (`pooch
//!    relay`), configured with `--backup-relay`.
//! 3. A **tunnel** (Cloudflare Tunnel, Tailscale Funnel): not built; the
//!    flag only explains that.
//! 4. **Private mode** (Veilid): not built; refused with "coming later".
//!
//! A host on a public IP needs none of this, and one used only on its LAN
//! works but is reported as LAN-only.
//!
//! [`decide`] is a pure function of what was found ([`LadderInput`]), so
//! every case is tested without a router. [`Router`] is the only part that
//! talks to the network.

use crate::error::CoreError;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4};
use std::num::NonZeroU16;
use std::sync::Arc;
use std::sync::atomic::AtomicU64;
use std::time::{Duration, Instant};

use tokio::sync::oneshot;

/// What port mapping achieved.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MappingResult {
    /// The router's external address for the QUIC (UDP) port.
    pub udp: Option<SocketAddrV4>,
    /// The router's external address for the relay (TCP) port.
    pub tcp: Option<SocketAddrV4>,
    /// Which protocols answered: (UPnP, NAT-PMP, PCP), if probed.
    pub protocols: Option<(bool, bool, bool)>,
}

/// Everything [`decide`] looks at.
#[derive(Clone, Debug, Default)]
pub struct LadderInput {
    /// The address this machine uses on its network, if any.
    pub lan_ip: Option<Ipv4Addr>,
    /// Bound to loopback only (tests and `--local`).
    pub loopback_only: bool,
    /// Port mapping result; `None` if it was not tried.
    pub mapping: Option<MappingResult>,
    /// A backup relay URL.
    pub backup_relay: Option<String>,
    /// `--tunnel` was asked for.
    pub tunnel_requested: bool,
    /// The public address the host entered, after opening both ports in the
    /// router by hand.
    pub public_address: Option<Ipv4Addr>,
}

/// Which case applies.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Case {
    /// The host opened the ports by hand and entered this public address.
    /// Nobody here can check either.
    Entered(Ipv4Addr),
    /// Bound to this machine only.
    Loopback,
    /// This machine has a public address.
    PublicIp(Ipv4Addr),
    /// The router forwards our ports.
    Mapped {
        /// The public address.
        external: Ipv4Addr,
        /// The relay's TCP port was mapped too.
        relay_mapped: bool,
    },
    /// Mapping worked but the router itself is behind another NAT
    /// (carrier-grade NAT, or a second router).
    DoubleNat {
        /// What the router thinks its public address is.
        router_external: Ipv4Addr,
    },
    /// Using a member's backup relay.
    BackupRelay(String),
    /// Only people on the same network can join.
    LanOnly(Option<Ipv4Addr>),
}

/// The outcome: what goes in invites, and what to tell the host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReachReport {
    /// The case.
    pub case: Case,
    /// Relay URLs for invites, best first.
    pub invite_relays: Vec<String>,
    /// Direct addresses for invites.
    pub invite_direct: Vec<SocketAddr>,
    /// Port mapping result, if tried.
    pub mapping: Option<MappingResult>,
    /// The tunnel was asked for (not built yet).
    pub tunnel_requested: bool,
    /// The port of our relay (TCP), on this computer.
    pub relay_port: u16,
    /// The port of our connections (UDP), on this computer.
    pub quic_port: u16,
    /// The public address the host entered, whether or not it counts now.
    pub entered: Option<Ipv4Addr>,
}

impl ReachReport {
    /// True if `url` is the backup relay (served elsewhere, not by us).
    pub fn case_is_backup(&self, url: &str) -> bool {
        matches!(&self.case, Case::BackupRelay(b) if b == url)
    }

    /// A short, plain description for the console and `doctor`.
    pub fn summary(&self) -> String {
        match &self.case {
            Case::Entered(ip) => format!(
                "Invite links lead to {ip}, the public address you entered. Pooch can't check from here whether it is right and your router lets people in."
            ),
            Case::Loopback => "Only this computer can connect (local test mode).".into(),
            Case::PublicIp(ip) => format!("Reachable from the internet at {ip}."),
            Case::Mapped {
                external,
                relay_mapped: true,
            } => format!(
                "Your router opened the ports automatically. Reachable from the internet at {external}."
            ),
            Case::Mapped { external, .. } => format!(
                "Your router opened the connection port, but not the relay port. People can join from {external}, but some networks may not connect."
            ),
            Case::DoubleNat { .. } => "Your router opened the ports, but your internet provider puts another router in front of it, so people outside can't reach you.".into(),
            Case::BackupRelay(url) => format!("People connect through your backup server at {url}."),
            Case::LanOnly(_) => "Only people on your own network can join right now.".into(),
        }
    }

    /// The one thing the host can do about it, if anything.
    pub fn action(&self) -> Option<&'static str> {
        match &self.case {
            Case::DoubleNat { .. } => Some(
                "Ask your internet provider for a public IPv4 address of your own. Until then, only people on your own network can join.",
            ),
            Case::LanOnly(_) if self.mapping.is_none() => {
                Some("Let Pooch ask your router by starting without --no-port-mapping.")
            }
            Case::LanOnly(_) if self.router_silent() => Some(
                "Your router gave no answer. UPnP may be off in its settings, or a firewall on this computer kept the answer out. Or open both ports in the router by hand, and start with --public-address <your public address>.",
            ),
            Case::LanOnly(_) => Some(
                "Turn on UPnP in your router's settings. Or open both ports in it by hand, and start with --public-address <your public address>.",
            ),
            _ => None,
        }
    }

    /// The router was asked, and nothing answered at all: it may not do
    /// such things, or the answer didn't get through to us.
    pub fn router_silent(&self) -> bool {
        self.mapping.as_ref().is_some_and(|m| {
            let said = m.protocols.is_some_and(|(u, n, p)| u || n || p);
            !said && m.udp.is_none() && m.tcp.is_none()
        })
    }
}

/// True for addresses the internet can route to us.
pub fn is_public(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    !(ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_unspecified()
        || ip.is_broadcast()
        || ip.is_documentation()
        || ip.is_multicast()
        // 100.64.0.0/10, carrier-grade NAT.
        || (o[0] == 100 && (o[1] & 0xC0) == 64)
        // 192.0.0.0/24 and 198.18.0.0/15.
        || (o[0] == 192 && o[1] == 0 && o[2] == 0)
        || (o[0] == 198 && (o[1] & 0xFE) == 18))
}

/// The public address a host types in, as their router or provider names it.
pub fn public_address(text: &str) -> Result<Ipv4Addr, CoreError> {
    let Ok(ip) = text.trim().parse::<Ipv4Addr>() else {
        return Err(CoreError::Cannot(
            "That isn't an address Pooch can use.".into(),
            "Enter the public IPv4 address only: four numbers with dots, such as 81.2.3.4. Your router's settings show it. Names, ports and IPv6 addresses don't work here.",
        ));
    };
    // (From 224 on they are for other things.)
    if !is_public(ip) || ip.octets()[0] >= 224 || ip.octets()[0] == 0 {
        return Err(CoreError::Cannot(
            format!("{ip} isn't a public address: it works only on your own network, if at all."),
            "Look in your router's settings for its address on the internet. If that one begins with 10, 100.64 to 100.127, 172.16 to 172.31 or 192.168, your provider has another router in front, and opening ports can't help.",
        ));
    }
    Ok(ip)
}

/// Decides the case and the invite addresses.
pub fn decide(input: &LadderInput, relay_port: u16, quic_port: u16) -> ReachReport {
    let url = |ip: IpAddr, port: u16| format!("http://{}", SocketAddr::new(ip, port));
    let mut report = ReachReport {
        case: Case::LanOnly(input.lan_ip),
        invite_relays: Vec::new(),
        invite_direct: Vec::new(),
        mapping: input.mapping.clone(),
        tunnel_requested: input.tunnel_requested,
        relay_port,
        quic_port,
        entered: input.public_address,
    };
    if input.loopback_only {
        let lo = IpAddr::V4(Ipv4Addr::LOCALHOST);
        report.case = Case::Loopback;
        report.invite_relays.push(url(lo, relay_port));
        report.invite_direct.push(SocketAddr::new(lo, quic_port));
        return report;
    }
    let lan = input.lan_ip.map(IpAddr::V4);
    // LAN addresses go last, so members on the same network still connect
    // directly.
    let add_lan = |r: &mut ReachReport| {
        if let Some(ip) = lan {
            r.invite_relays.push(url(ip, relay_port));
            r.invite_direct.push(SocketAddr::new(ip, quic_port));
        }
    };
    if let Some(ip) = input.lan_ip.filter(|ip| is_public(*ip)) {
        report.case = Case::PublicIp(ip);
        add_lan(&mut report);
        return report;
    }
    // The router's own word counts more than what somebody typed once: it
    // knows its address now.
    let opened_all = input.mapping.as_ref().is_some_and(|m| {
        m.udp.is_some_and(|u| {
            is_public(*u.ip())
                && (m.tcp.is_some_and(|t| t.ip() == u.ip())
                    || input.public_address != Some(*u.ip()))
        })
    });
    if let Some(ip) = input.public_address.filter(|_| !opened_all) {
        report.case = Case::Entered(ip);
        report.invite_relays.push(url(ip.into(), relay_port));
        report
            .invite_direct
            .push(SocketAddr::new(ip.into(), quic_port));
        add_lan(&mut report);
        return report;
    }
    if let Some(m) = &input.mapping
        && let Some(udp) = m.udp
    {
        if is_public(*udp.ip()) {
            let relay_mapped = m.tcp.is_some_and(|t| t.ip() == udp.ip());
            if let (true, Some(t)) = (relay_mapped, m.tcp) {
                report
                    .invite_relays
                    .push(url(IpAddr::V4(*t.ip()), t.port()));
            }
            report.invite_direct.push(SocketAddr::V4(udp));
            report.case = Case::Mapped {
                external: *udp.ip(),
                relay_mapped,
            };
            add_lan(&mut report);
            return report;
        }
        report.case = Case::DoubleNat {
            router_external: *udp.ip(),
        };
    }
    if let Some(b) = &input.backup_relay {
        report.invite_relays.push(b.clone());
        report.case = Case::BackupRelay(b.clone());
        add_lan(&mut report);
        return report;
    }
    if !matches!(report.case, Case::DoubleNat { .. }) {
        report.case = Case::LanOnly(input.lan_ip);
    }
    add_lan(&mut report);
    report
}

/// This machine's address on its network: the source address the OS would
/// use for an outside destination. Uses `connect` on a UDP socket, which
/// only consults the routing table; **no packet is sent**.
pub fn lan_ipv4() -> Option<Ipv4Addr> {
    let s = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    // 192.0.2.1 is TEST-NET-1 (documentation); nothing is sent to it.
    s.connect("192.0.2.1:9").ok()?;
    match s.local_addr().ok()?.ip() {
        IpAddr::V4(ip) if !ip.is_unspecified() && !ip.is_loopback() => Some(ip),
        _ => None,
    }
}

/// Whether this computer has any way out: a default route (IPv4 or IPv6),
/// or a route to one of `servers` (a network without a router has no
/// default route, and still leads to a host on it). Asks the routing table
/// only, as [`lan_ipv4`] does; **no packet is sent**. True says nothing
/// about the internet beyond the router.
pub fn has_route(servers: &[SocketAddr]) -> bool {
    // 2001:db8::/32 is for documentation.
    let v6 = Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 1);
    let out = |to: SocketAddr| route_to(to).filter(|ip| !ip.is_loopback());
    lan_ipv4().is_some()
        || out(SocketAddr::new(v6.into(), 9)).is_some()
        || servers.iter().any(|s| route_to(*s).is_some())
}

/// The address the system would use to reach `to`, if it knows a way.
pub(crate) fn route_to(to: SocketAddr) -> Option<IpAddr> {
    let any: IpAddr = match to {
        SocketAddr::V4(_) => Ipv4Addr::UNSPECIFIED.into(),
        SocketAddr::V6(_) => Ipv6Addr::UNSPECIFIED.into(),
    };
    let s = std::net::UdpSocket::bind(SocketAddr::new(any, 0)).ok()?;
    s.connect(to).ok()?;
    let ip = s.local_addr().ok()?.ip();
    (!ip.is_unspecified()).then_some(ip)
}

/// A router that isn't there, for tests: the only one that is asked then.
#[derive(Clone, Debug)]
pub struct StandIn {
    /// Where UPnP's search for anybody goes.
    pub at: SocketAddr,
    /// Where its search for the gateway goes, if there is one.
    pub gateway: Option<SocketAddr>,
    /// How often it is asked where it is.
    pub every: Duration,
    /// How many seconds the clock on the wall is ahead: a computer that
    /// slept.
    pub ahead: Arc<AtomicU64>,
}

/// What the router is asked for.
#[derive(Clone, Debug)]
pub struct Ask {
    /// This computer's address on its network.
    pub here: Ipv4Addr,
    /// The port of our relay (TCP), on this computer.
    pub relay_port: u16,
    /// The port of our connections (UDP), on this computer.
    pub quic_port: u16,
    /// The public ports that people know, for the relay and for connections.
    pub public_ports: Option<(u16, u16)>,
    /// How the router lists what it opened.
    pub name: String,
    /// Another router to ask, in tests.
    pub stand_in: Option<StandIn>,
}

/// How often the router is asked where it is, and for what is missing.
const ASK_EVERY: Duration = Duration::from_secs(60);
/// How long a router may take to open both ports before somebody is told
/// that it didn't.
const SLOW_ROUTER: Duration = Duration::from_secs(10);

/// The router's two ports, kept open and looked at again and again until
/// this is dropped or [closed](Router::close). UPnP first
/// (`upnp.rs`). If that doesn't do, also NAT-PMP and PCP, which
/// `portmapper` speaks.
#[derive(Debug)]
pub struct Router {
    ask: Ask,
    since: Instant,
    upnp: crate::upnp::Upnp,
    other: Option<Other>,
}

/// NAT-PMP and PCP.
#[derive(Debug)]
struct Other {
    udp: portmapper::Client,
    tcp: portmapper::Client,
    probe: Option<oneshot::Receiver<Result<portmapper::ProbeOutput, portmapper::ProbeError>>>,
    /// Which of them answered: (NAT-PMP, PCP).
    answered: (bool, bool),
    asked: Instant,
}

impl Other {
    fn new() -> Other {
        let mk = |protocol| {
            portmapper::Client::new(portmapper::Config {
                enable_upnp: false,
                enable_pcp: true,
                enable_nat_pmp: true,
                protocol,
            })
        };
        let (udp, tcp) = (mk(portmapper::Protocol::Udp), mk(portmapper::Protocol::Tcp));
        // (It chooses between the two by what it heard last. So the ports
        // are only asked for when the answer is there.)
        let probe = Some(udp.probe());
        drop(tcp.probe());
        Other {
            udp,
            tcp,
            probe,
            answered: (false, false),
            asked: Instant::now(),
        }
    }

    fn now(&mut self, ask: &Ask) -> (Option<SocketAddrV4>, Option<SocketAddrV4>) {
        let heard = match self.probe.as_mut().map(oneshot::Receiver::try_recv) {
            Some(Ok(answer)) => Some(answer.ok()),
            Some(Err(oneshot::error::TryRecvError::Closed)) => Some(None),
            _ => None,
        };
        if let Some(answer) = heard {
            self.probe = None;
            self.answered = answer.map_or((false, false), |p| (p.nat_pmp, p.pcp));
            for (client, port) in [(&self.udp, ask.quic_port), (&self.tcp, ask.relay_port)] {
                if let Some(port) = NonZeroU16::new(port) {
                    client.update_local_port(port);
                }
            }
        }
        let udp = *self.udp.watch_external_address().borrow();
        let tcp = *self.tcp.watch_external_address().borrow();
        if (udp.is_none() || tcp.is_none()) && self.asked.elapsed() >= ASK_EVERY {
            self.asked = Instant::now();
            self.udp.procure_mapping();
            self.tcp.procure_mapping();
        }
        (udp, tcp)
    }
}

impl Router {
    /// Asks. The answers come later ([`Router::now`]).
    pub fn ask(ask: Ask) -> Router {
        let wanted = crate::upnp::Wanted {
            here: ask.here,
            ports: (ask.relay_port, ask.quic_port),
            public: ask.public_ports,
            name: ask.name.clone(),
        };
        let every = ask.stand_in.as_ref().map_or(ASK_EVERY, |s| s.every);
        Router {
            upnp: crate::upnp::Upnp::ask(wanted, every, ask.stand_in.clone()),
            other: None,
            since: Instant::now(),
            ask,
        }
    }

    /// Waits for both ports, up to `wait`.
    pub async fn answers(&mut self, wait: Duration) -> MappingResult {
        let deadline = Instant::now() + wait;
        loop {
            let now = self.now();
            if (now.udp.is_some() && now.tcp.is_some()) || Instant::now() >= deadline {
                return now;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// What it has agreed to at this moment.
    pub fn now(&mut self) -> MappingResult {
        let f = self.upnp.found();
        if f.udp.is_some() && f.tcp.is_some() {
            self.other = None;
        } else if f.tried && self.other.is_none() && self.ask.stand_in.is_none() {
            self.other = Some(Other::new());
        }
        let (udp, tcp) = self
            .other
            .as_mut()
            .map_or((None, None), |o| o.now(&self.ask));
        let (pmp, pcp) = self.other.as_ref().map_or((false, false), |o| o.answered);
        MappingResult {
            udp: f.udp.or(udp),
            tcp: f.tcp.or(tcp),
            protocols: f.tried.then_some((f.answered, pmp, pcp)),
        }
    }

    /// It may still be at it: what it says now is perhaps only half of it.
    pub fn may_take_longer(&mut self) -> bool {
        let now = self.now();
        (now.udp.is_none() || now.tcp.is_none()) && self.since.elapsed() < SLOW_ROUTER
    }

    /// Gives the ports back.
    pub async fn close(self) {
        self.upnp.close().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lan() -> Option<Ipv4Addr> {
        Some(Ipv4Addr::new(192, 168, 1, 20))
    }

    /// The ports were opened by hand, and the address entered.
    #[test]
    fn an_entered_address_counts_where_the_router_says_nothing_better() {
        let mine = Ipv4Addr::new(81, 2, 3, 4);
        let with = |mapping: Option<MappingResult>, lan_ip| {
            decide(
                &LadderInput {
                    lan_ip,
                    mapping,
                    public_address: Some(mine),
                    ..Default::default()
                },
                4433,
                4434,
            )
        };
        let at = |ip: [u8; 4], port| Some(SocketAddrV4::new(ip.into(), port));
        let silent = MappingResult::default();
        let second_router = MappingResult {
            udp: at([100, 70, 0, 1], 4434),
            ..MappingResult::default()
        };
        let partly = MappingResult {
            udp: at([81, 2, 3, 4], 4434),
            ..MappingResult::default()
        };
        for m in [None, Some(silent), Some(second_router), Some(partly)] {
            let r = with(m.clone(), lan());
            assert_eq!(r.case, Case::Entered(mine), "{m:?}");
            assert_eq!(
                r.invite_relays,
                ["http://81.2.3.4:4433", "http://192.168.1.20:4433"]
            );
            assert_eq!(r.invite_direct[0].to_string(), "81.2.3.4:4434");
            assert_eq!(r.invite_direct.len(), 2);
            assert!(r.summary().contains("can't check"), "{}", r.summary());
        }
        // The router knows better: it opened the ports, at its address now.
        let moved = MappingResult {
            udp: at([81, 9, 9, 9], 50001),
            tcp: at([81, 9, 9, 9], 50002),
            ..MappingResult::default()
        };
        let r = with(Some(moved), lan());
        assert!(matches!(r.case, Case::Mapped { .. }));
        assert!(!r.invite_relays.iter().any(|u| u.contains("81.2.3.4")));
        let r = with(None, Some(Ipv4Addr::new(203, 0, 114, 7)));
        assert!(matches!(r.case, Case::PublicIp(_)));
    }

    #[test]
    fn only_a_public_address_can_be_entered() {
        assert_eq!(
            public_address(" 81.2.3.4 ").unwrap(),
            Ipv4Addr::new(81, 2, 3, 4)
        );
        for no in [
            "192.168.1.20",
            "10.0.0.1",
            "100.64.0.1",
            "127.0.0.1",
            "0.0.0.0",
            "255.255.255.255",
            "240.0.0.1",
            "81.2.3.4:4433",
            "2001:db8::1",
            "home.example.org",
            "",
        ] {
            assert!(public_address(no).is_err(), "{no}");
        }
        let e = public_address("192.168.1.20").unwrap_err().to_string();
        assert!(e.contains("only on your own network"), "{e}");
    }

    #[test]
    fn public_ip_needs_nothing() {
        let r = decide(
            &LadderInput {
                lan_ip: Some(Ipv4Addr::new(203, 0, 114, 7)),
                ..Default::default()
            },
            4433,
            4434,
        );
        assert_eq!(r.case, Case::PublicIp(Ipv4Addr::new(203, 0, 114, 7)));
        assert_eq!(r.invite_relays, vec!["http://203.0.114.7:4433"]);
    }

    #[test]
    fn mapped_router_puts_the_public_address_first() {
        let ext = Ipv4Addr::new(81, 2, 3, 4);
        let r = decide(
            &LadderInput {
                lan_ip: lan(),
                mapping: Some(MappingResult {
                    udp: Some(SocketAddrV4::new(ext, 50001)),
                    tcp: Some(SocketAddrV4::new(ext, 50002)),
                    protocols: Some((true, false, false)),
                }),
                ..Default::default()
            },
            4433,
            4434,
        );
        assert_eq!(
            r.case,
            Case::Mapped {
                external: ext,
                relay_mapped: true
            }
        );
        assert_eq!(
            r.invite_relays,
            vec!["http://81.2.3.4:50002", "http://192.168.1.20:4433"]
        );
        assert_eq!(r.invite_direct[0], "81.2.3.4:50001".parse().unwrap());
    }

    #[test]
    fn udp_only_mapping_is_reported() {
        let ext = Ipv4Addr::new(81, 2, 3, 4);
        let r = decide(
            &LadderInput {
                lan_ip: lan(),
                mapping: Some(MappingResult {
                    udp: Some(SocketAddrV4::new(ext, 4434)),
                    tcp: None,
                    protocols: None,
                }),
                ..Default::default()
            },
            4433,
            4434,
        );
        assert_eq!(
            r.case,
            Case::Mapped {
                external: ext,
                relay_mapped: false
            }
        );
        assert_eq!(r.invite_relays, vec!["http://192.168.1.20:4433"]);
    }

    #[test]
    fn carrier_grade_nat_falls_through_to_the_backup_relay() {
        let mapping = Some(MappingResult {
            udp: Some(SocketAddrV4::new(Ipv4Addr::new(100, 72, 1, 1), 4434)),
            tcp: None,
            protocols: None,
        });
        let r = decide(
            &LadderInput {
                lan_ip: lan(),
                mapping: mapping.clone(),
                ..Default::default()
            },
            4433,
            4434,
        );
        assert_eq!(
            r.case,
            Case::DoubleNat {
                router_external: Ipv4Addr::new(100, 72, 1, 1)
            }
        );
        let r = decide(
            &LadderInput {
                lan_ip: lan(),
                mapping,
                backup_relay: Some("http://198.51.100.9:4433".into()),
                ..Default::default()
            },
            4433,
            4434,
        );
        assert_eq!(r.case, Case::BackupRelay("http://198.51.100.9:4433".into()));
        assert_eq!(r.invite_relays[0], "http://198.51.100.9:4433");
    }

    #[test]
    fn no_router_means_lan_only() {
        let r = decide(
            &LadderInput {
                lan_ip: lan(),
                mapping: Some(MappingResult::default()),
                tunnel_requested: true,
                ..Default::default()
            },
            4433,
            4434,
        );
        assert_eq!(r.case, Case::LanOnly(lan()));
        assert!(r.tunnel_requested);
        // No answer: that may be this computer's own firewall.
        assert!(r.router_silent());
        let what = r.action().unwrap();
        assert!(what.contains("UPnP may be off") && what.contains("firewall"));
        let refused = decide(
            &LadderInput {
                lan_ip: lan(),
                mapping: Some(MappingResult {
                    protocols: Some((true, false, false)),
                    ..MappingResult::default()
                }),
                ..Default::default()
            },
            4433,
            4434,
        );
        assert!(!refused.router_silent());
        assert!(!refused.action().unwrap().contains("firewall"));
        let not_tried = decide(
            &LadderInput {
                lan_ip: lan(),
                ..Default::default()
            },
            4433,
            4434,
        );
        assert!(
            not_tried
                .action()
                .is_some_and(|a| a.contains("without --no-port-mapping"))
        );
        let r = decide(
            &LadderInput {
                loopback_only: true,
                ..Default::default()
            },
            1,
            2,
        );
        assert_eq!(r.case, Case::Loopback);
        assert_eq!(r.action(), None);
        assert_eq!(r.invite_relays, vec!["http://127.0.0.1:1"]);
    }

    #[test]
    fn a_server_on_this_computer_can_always_be_reached() {
        // Also on a machine without any network (as some CI jobs are).
        assert!(has_route(&["127.0.0.1:9".parse().unwrap()]));
        assert_eq!(
            route_to("127.0.0.1:9".parse().unwrap()),
            Some(Ipv4Addr::LOCALHOST.into())
        );
    }

    #[test]
    fn public_address_classification() {
        assert!(is_public(Ipv4Addr::new(81, 2, 3, 4)));
        for ip in [
            [10, 0, 0, 1],
            [172, 16, 0, 1],
            [192, 168, 0, 1],
            [100, 64, 0, 1],
            [100, 127, 255, 1],
            [127, 0, 0, 1],
            [169, 254, 1, 1],
            [192, 0, 2, 1],
        ] {
            assert!(!is_public(Ipv4Addr::from(ip)), "{ip:?}");
        }
        assert!(is_public(Ipv4Addr::new(100, 128, 0, 1)));
    }
}
