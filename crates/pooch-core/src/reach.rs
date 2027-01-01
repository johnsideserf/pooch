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

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4};
use std::num::NonZeroU16;
use std::time::Duration;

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
}

/// Which case applies.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Case {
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
}

impl ReachReport {
    /// True if `url` is the backup relay (served elsewhere, not by us).
    pub fn case_is_backup(&self, url: &str) -> bool {
        matches!(&self.case, Case::BackupRelay(b) if b == url)
    }

    /// A short, plain description for the console and `doctor`.
    pub fn summary(&self) -> String {
        match &self.case {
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
                "Your router gave no answer. UPnP may be off in its settings, or a firewall on this computer kept the answer out.",
            ),
            Case::LanOnly(_) => Some("Turn on UPnP in your router's settings."),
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
fn route_to(to: SocketAddr) -> Option<IpAddr> {
    let any: IpAddr = match to {
        SocketAddr::V4(_) => Ipv4Addr::UNSPECIFIED.into(),
        SocketAddr::V6(_) => Ipv6Addr::UNSPECIFIED.into(),
    };
    let s = std::net::UdpSocket::bind(SocketAddr::new(any, 0)).ok()?;
    s.connect(to).ok()?;
    let ip = s.local_addr().ok()?.ip();
    (!ip.is_unspecified()).then_some(ip)
}

/// What the router was asked for: `quic_port` (UDP) and `relay_port` (TCP),
/// forwarded to this computer. The clients keep that alive, and renew it,
/// until this is dropped.
#[derive(Debug)]
pub struct Router {
    udp: portmapper::Client,
    tcp: portmapper::Client,
    probe: Option<oneshot::Receiver<Result<portmapper::ProbeOutput, portmapper::ProbeError>>>,
    protocols: Option<(bool, bool, bool)>,
}

impl Router {
    /// Asks. The answers come later ([`Router::now`]).
    pub fn ask(relay_port: u16, quic_port: u16) -> Router {
        let mk = |protocol| {
            portmapper::Client::new(portmapper::Config {
                enable_upnp: true,
                enable_pcp: true,
                enable_nat_pmp: true,
                protocol,
            })
        };
        let udp = mk(portmapper::Protocol::Udp);
        let tcp = mk(portmapper::Protocol::Tcp);
        let probe = udp.probe();
        if let Some(p) = NonZeroU16::new(quic_port) {
            udp.update_local_port(p);
        }
        if let Some(p) = NonZeroU16::new(relay_port) {
            tcp.update_local_port(p);
        }
        Router {
            udp,
            tcp,
            probe: Some(probe),
            protocols: None,
        }
    }

    /// Waits for both ports, up to `wait`.
    pub async fn answers(&mut self, wait: Duration) -> MappingResult {
        let mut udp_w = self.udp.watch_external_address();
        let mut tcp_w = self.tcp.watch_external_address();
        let deadline = tokio::time::Instant::now() + wait;
        loop {
            let (u, t) = (*udp_w.borrow(), *tcp_w.borrow());
            if u.is_some() && t.is_some() {
                break;
            }
            tokio::select! {
                _ = tokio::time::sleep_until(deadline) => break,
                r = udp_w.changed() => if r.is_err() { break },
                r = tcp_w.changed() => if r.is_err() { break },
            }
        }
        if let Some(probe) = self.probe.as_mut()
            && let Ok(answer) = tokio::time::timeout(Duration::from_millis(100), probe).await
        {
            self.probe = None;
            if let Ok(Ok(p)) = answer {
                self.protocols = Some((p.upnp, p.nat_pmp, p.pcp));
            }
        }
        self.now()
    }

    /// What it has agreed to at this moment.
    pub fn now(&mut self) -> MappingResult {
        if let Some(Ok(answer)) = self.probe.as_mut().map(oneshot::Receiver::try_recv) {
            self.probe = None;
            self.protocols = answer.ok().map(|p| (p.upnp, p.nat_pmp, p.pcp));
        }
        MappingResult {
            udp: *self.udp.watch_external_address().borrow(),
            tcp: *self.tcp.watch_external_address().borrow(),
            protocols: self.protocols,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lan() -> Option<Ipv4Addr> {
        Some(Ipv4Addr::new(192, 168, 1, 20))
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
