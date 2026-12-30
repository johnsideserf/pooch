//! How to reach the host, per transport.
//!
//! ```text
//! dial      = [ transport: uint, body: bstr ]
//! iroh body = [ endpoint: bstr .size 32,      ; Iroh endpoint ID
//!               relays: [* tstr],             ; community relay URLs
//!               direct: [* bstr] ]            ; 6 bytes (IPv4) or 18 (IPv6):
//!                                             ; address then port, big-endian
//! ```
//!
//! The body is opaque bytes inside the dial, so an app that does not know
//! a transport can skip it and still read the rest of the link.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use pooch_wire::WireError;
use pooch_wire::codec::{Dec, Enc};

/// Transport number for Iroh.
pub const TRANSPORT_IROH: u64 = 1;
const MAX_RELAYS: u64 = 4;
const MAX_DIRECT: u64 = 8;
const MAX_URL: usize = 256;

/// How to reach the host over Iroh.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IrohDial {
    /// The host's Iroh endpoint ID (its transport public key).
    pub endpoint: [u8; 32],
    /// Community relay URLs (the host's own relay, never a public one).
    pub relays: Vec<String>,
    /// Direct UDP addresses.
    pub direct: Vec<SocketAddr>,
}

/// One way to reach the host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TransportDial {
    /// Iroh QUIC.
    Iroh(IrohDial),
    /// A transport this build does not know; kept so the link round-trips.
    Unknown {
        /// Its transport number.
        transport: u64,
        /// Its body, unread.
        body: Vec<u8>,
    },
}

fn encode_addr(a: &SocketAddr) -> Vec<u8> {
    let mut out = match a.ip() {
        IpAddr::V4(ip) => ip.octets().to_vec(),
        IpAddr::V6(ip) => ip.octets().to_vec(),
    };
    out.extend_from_slice(&a.port().to_be_bytes());
    out
}

fn decode_addr(b: &[u8]) -> Result<SocketAddr, WireError> {
    let port = |p: &[u8]| u16::from_be_bytes([p[0], p[1]]);
    match b.len() {
        6 => {
            let ip = Ipv4Addr::new(b[0], b[1], b[2], b[3]);
            Ok(SocketAddr::new(IpAddr::V4(ip), port(&b[4..])))
        }
        18 => {
            let mut o = [0u8; 16];
            o.copy_from_slice(&b[..16]);
            Ok(SocketAddr::new(
                IpAddr::V6(Ipv6Addr::from(o)),
                port(&b[16..]),
            ))
        }
        n => Err(WireError::Shape(format!(
            "address must be 6 or 18 bytes, got {n}"
        ))),
    }
}

impl IrohDial {
    fn encode_body(&self) -> Vec<u8> {
        let mut e = Enc::new();
        e.array(3).bytes(&self.endpoint);
        e.list(&self.relays, |e, r| {
            e.str(r);
        });
        e.list(&self.direct, |e, a| {
            e.bytes(&encode_addr(a));
        });
        e.into_bytes()
    }

    fn decode_body(b: &[u8]) -> Result<IrohDial, WireError> {
        let mut d = Dec::new(b);
        d.array_of(3)?;
        let endpoint = <[u8; 32]>::try_from(d.bytes()?)
            .map_err(|_| WireError::Shape("endpoint must be 32 bytes".into()))?;
        let n = d.array_any()?;
        if n > MAX_RELAYS {
            return Err(WireError::Shape("too many relays".into()));
        }
        let mut relays = Vec::new();
        for _ in 0..n {
            let r = d.str()?;
            if r.len() > MAX_URL {
                return Err(WireError::Shape("relay URL too long".into()));
            }
            relays.push(r);
        }
        let n = d.array_any()?;
        if n > MAX_DIRECT {
            return Err(WireError::Shape("too many addresses".into()));
        }
        let mut direct = Vec::new();
        for _ in 0..n {
            direct.push(decode_addr(d.bytes()?)?);
        }
        d.finish()?;
        Ok(IrohDial {
            endpoint,
            relays,
            direct,
        })
    }
}

impl TransportDial {
    pub(crate) fn write(&self, e: &mut Enc) {
        match self {
            TransportDial::Iroh(i) => {
                e.array(2).u64(TRANSPORT_IROH).bytes(&i.encode_body());
            }
            TransportDial::Unknown { transport, body } => {
                e.array(2).u64(*transport).bytes(body);
            }
        }
    }

    pub(crate) fn read(d: &mut Dec<'_>) -> Result<TransportDial, WireError> {
        d.array_of(2)?;
        let transport = d.u64()?;
        let body = d.bytes()?;
        Ok(match transport {
            TRANSPORT_IROH => TransportDial::Iroh(IrohDial::decode_body(body)?),
            other => TransportDial::Unknown {
                transport: other,
                body: body.to_vec(),
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_round_trip() {
        for s in ["192.0.2.1:7788", "[2001:db8::1]:443", "0.0.0.0:0"] {
            let a: SocketAddr = s.parse().unwrap();
            assert_eq!(decode_addr(&encode_addr(&a)).unwrap(), a);
        }
        assert!(decode_addr(&[1, 2, 3]).is_err());
    }
}
