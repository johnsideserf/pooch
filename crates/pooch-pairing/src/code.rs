//! The codes a person moves from the old device to the new one.
//!
//! ## Short code
//!
//! 20 characters in Crockford base32, shown in groups of four, e.g.
//! `1KQ7-M3XP-A9TR-WHE4-ZAB0`. It packs 100 bits:
//!
//! ```text
//! version:4 = 1 | relay IPv4:32 | relay port:16 | nameplate:16 | password:32
//! ```
//!
//! - **relay** is the community relay's IPv4 address and port (the old
//!   device is reachable through it, and nothing else is contacted);
//! - **nameplate** is public and random; both sides derive the old
//!   device's one-time Iroh endpoint key from (relay, nameplate), so the
//!   new device knows what to dial. Anyone can compute that key too; the
//!   worst they can do is take the endpoint ID first and make the run
//!   fail (they still do not know the password);
//! - **password** is the SPAKE2 password (one guess per run).
//!
//! Crockford base32 reads `O` as `0` and `I`/`L` as `1`, ignores case,
//! dashes and spaces, so a code read aloud still works.
//!
//! ## QR payload
//!
//! `POOCH:PAIR:` followed by RFC 4648 base32 (no padding) of
//! `[1, relay URL, endpoint ID, [direct addrs], password(16)]`. Uppercase
//! base32 fits the QR alphanumeric mode. The endpoint ID is random and the
//! password is 128 bits. It is also the "long code" to copy when the relay
//! has an IPv6 address or a host name and so cannot fit a short code.

use core::fmt;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4};

use pooch_crypto::{derive_key, hash_blake3};
use pooch_wire::WireError;
use pooch_wire::codec::{Enc, decode_canonical};

/// The QR payload prefix.
pub const QR_PREFIX: &str = "POOCH:PAIR:";
const CROCKFORD: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
const SHORT_LEN: usize = 20;
const SHORT_VERSION: u8 = 1;

/// A code that could not be read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CodeError {
    /// Wrong length or characters.
    Unreadable,
    /// Made by a newer Pooch.
    NewerVersion,
}

impl fmt::Display for CodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CodeError::Unreadable => f.write_str(
                "That code isn't complete. Check it against your other device: it is 20 letters and numbers, or a long code starting POOCH:PAIR:.",
            ),
            CodeError::NewerVersion => f.write_str(
                "That code was made by a newer version of Pooch. Update Pooch on this device first.",
            ),
        }
    }
}

impl std::error::Error for CodeError {}

/// The typed short code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShortCode {
    /// The community relay.
    pub relay: SocketAddrV4,
    /// Public, random; names this run.
    pub nameplate: u16,
    /// The SPAKE2 password.
    pub password: [u8; 4],
}

/// The scanned (or copied) QR payload.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QrPayload {
    /// The community relay URL.
    pub relay_url: String,
    /// The old device's one-time Iroh endpoint ID.
    pub endpoint: [u8; 32],
    /// Direct addresses of the old device, if any.
    pub direct: Vec<SocketAddr>,
    /// The SPAKE2 password.
    pub password: [u8; 16],
}

/// Either form.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PairingCode {
    /// Typed.
    Short(ShortCode),
    /// Scanned or pasted.
    Qr(QrPayload),
}

fn to_bits(bytes: &[u8; 13]) -> String {
    // 104 bits available; we use the top 100.
    let mut acc: u128 = 0;
    for b in bytes {
        acc = (acc << 8) | u128::from(*b);
    }
    acc >>= 4;
    let mut out = String::with_capacity(SHORT_LEN + 4);
    for i in 0..SHORT_LEN {
        if i > 0 && i % 4 == 0 {
            out.push('-');
        }
        let shift = 5 * (SHORT_LEN - 1 - i);
        out.push(CROCKFORD[((acc >> shift) & 31) as usize] as char);
    }
    out
}

fn crockford_value(c: char) -> Option<u8> {
    let c = c.to_ascii_uppercase();
    let c = match c {
        'O' => '0',
        'I' | 'L' => '1',
        other => other,
    };
    CROCKFORD
        .iter()
        .position(|&x| x as char == c)
        .and_then(|p| u8::try_from(p).ok())
}

impl ShortCode {
    fn pack(&self) -> [u8; 13] {
        let mut acc: u128 = u128::from(SHORT_VERSION);
        acc = (acc << 32) | u128::from(u32::from(*self.relay.ip()));
        acc = (acc << 16) | u128::from(self.relay.port());
        acc = (acc << 16) | u128::from(self.nameplate);
        acc = (acc << 32) | u128::from(u32::from_be_bytes(self.password));
        // 100 bits; left-align into 104.
        acc <<= 4;
        let full = acc.to_be_bytes();
        let mut out = [0u8; 13];
        out.copy_from_slice(&full[3..]);
        out
    }

    /// Parses a typed code.
    pub fn parse(s: &str) -> Result<ShortCode, CodeError> {
        let mut acc: u128 = 0;
        let mut n = 0;
        for c in s.chars() {
            if c == '-' || c.is_whitespace() {
                continue;
            }
            let v = crockford_value(c).ok_or(CodeError::Unreadable)?;
            acc = (acc << 5) | u128::from(v);
            n += 1;
            if n > SHORT_LEN {
                return Err(CodeError::Unreadable);
            }
        }
        if n != SHORT_LEN {
            return Err(CodeError::Unreadable);
        }
        let password = ((acc & 0xffff_ffff) as u32).to_be_bytes();
        let nameplate = ((acc >> 32) & 0xffff) as u16;
        let port = ((acc >> 48) & 0xffff) as u16;
        let ip = Ipv4Addr::from(((acc >> 64) & 0xffff_ffff) as u32);
        let version = ((acc >> 96) & 0xf) as u8;
        if version != SHORT_VERSION {
            return Err(CodeError::NewerVersion);
        }
        Ok(ShortCode {
            relay: SocketAddrV4::new(ip, port),
            nameplate,
            password,
        })
    }

    /// The old device's one-time endpoint secret key, from public data.
    pub fn endpoint_secret(&self) -> [u8; 32] {
        let mut m = self.relay.ip().octets().to_vec();
        m.extend_from_slice(&self.relay.port().to_be_bytes());
        m.extend_from_slice(&self.nameplate.to_be_bytes());
        derive_key("pooch pairing endpoint v1", &m)
    }

    /// The relay URL (the community relay serves plain HTTP on its port).
    pub fn relay_url(&self) -> String {
        format!("http://{}", self.relay)
    }
}

impl fmt::Display for ShortCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&to_bits(&self.pack()))
    }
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
        6 => Ok(SocketAddr::from(([b[0], b[1], b[2], b[3]], port(&b[4..])))),
        18 => {
            let mut o = [0u8; 16];
            o.copy_from_slice(&b[..16]);
            Ok(SocketAddr::from((o, port(&b[16..]))))
        }
        _ => Err(WireError::Shape("address length".into())),
    }
}

impl QrPayload {
    fn cbor(&self) -> Vec<u8> {
        let mut e = Enc::new();
        e.array(5).u64(1).str(&self.relay_url).bytes(&self.endpoint);
        e.list(&self.direct, |e, a| {
            e.bytes(&encode_addr(a));
        });
        e.bytes(&self.password);
        e.into_bytes()
    }

    /// Parses `POOCH:PAIR:...` text.
    pub fn parse(s: &str) -> Result<QrPayload, CodeError> {
        let s = s.trim();
        let body = s
            .strip_prefix(QR_PREFIX)
            .or_else(|| s.strip_prefix(&QR_PREFIX.to_ascii_lowercase()))
            .ok_or(CodeError::Unreadable)?;
        let bytes = data_encoding::BASE32_NOPAD
            .decode(body.to_ascii_uppercase().as_bytes())
            .map_err(|_| CodeError::Unreadable)?;
        decode_canonical(
            &bytes,
            |d| {
                d.array_of(5)?;
                if d.u64()? != 1 {
                    return Err(WireError::UnsupportedVersion(0));
                }
                let relay_url = d.str()?;
                let endpoint = <[u8; 32]>::try_from(d.bytes()?)
                    .map_err(|_| WireError::Shape("endpoint".into()))?;
                let direct = d.list(|d| decode_addr(d.bytes()?))?;
                let password = <[u8; 16]>::try_from(d.bytes()?)
                    .map_err(|_| WireError::Shape("password".into()))?;
                Ok(QrPayload {
                    relay_url,
                    endpoint,
                    direct,
                    password,
                })
            },
            QrPayload::cbor,
        )
        .map_err(|e| match e {
            WireError::UnsupportedVersion(_) => CodeError::NewerVersion,
            _ => CodeError::Unreadable,
        })
    }
}

impl fmt::Display for QrPayload {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{QR_PREFIX}{}",
            data_encoding::BASE32_NOPAD.encode(&self.cbor())
        )
    }
}

impl PairingCode {
    /// Reads either form.
    pub fn parse(s: &str) -> Result<PairingCode, CodeError> {
        if s.trim().to_ascii_uppercase().starts_with(QR_PREFIX) {
            QrPayload::parse(s).map(PairingCode::Qr)
        } else {
            ShortCode::parse(s).map(PairingCode::Short)
        }
    }

    /// The SPAKE2 password.
    pub fn password(&self) -> &[u8] {
        match self {
            PairingCode::Short(s) => &s.password,
            PairingCode::Qr(q) => &q.password,
        }
    }

    /// The public part, hashed: bound into SPAKE2 so a code is only good
    /// for the relay and endpoint it names.
    pub fn context(&self) -> [u8; 32] {
        let mut e = Enc::new();
        match self {
            PairingCode::Short(s) => {
                e.array(4)
                    .u64(1)
                    .bytes(&s.relay.ip().octets())
                    .u64(u64::from(s.relay.port()))
                    .u64(u64::from(s.nameplate));
            }
            PairingCode::Qr(q) => {
                e.array(3).u64(2).str(&q.relay_url).bytes(&q.endpoint);
            }
        }
        hash_blake3(&e.into_bytes()).0
    }

    /// The relay URL to reach the old device through.
    pub fn relay_url(&self) -> String {
        match self {
            PairingCode::Short(s) => s.relay_url(),
            PairingCode::Qr(q) => q.relay_url.clone(),
        }
    }

    /// The old device's endpoint ID, given a way to turn a secret key into
    /// its public endpoint ID (Iroh's, supplied by the caller).
    pub fn endpoint(&self, public_of: impl Fn(&[u8; 32]) -> [u8; 32]) -> [u8; 32] {
        match self {
            PairingCode::Short(s) => public_of(&s.endpoint_secret()),
            PairingCode::Qr(q) => q.endpoint,
        }
    }

    /// Direct addresses of the old device (QR only).
    pub fn direct(&self) -> &[SocketAddr] {
        match self {
            PairingCode::Short(_) => &[],
            PairingCode::Qr(q) => &q.direct,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn short_code_vector() {
        let c = ShortCode {
            relay: SocketAddrV4::new([192, 168, 1, 20].into(), 4433),
            nameplate: 0xBEEF,
            password: [0xDE, 0xAD, 0xBE, 0xEF],
        };
        let s = c.to_string();
        assert_eq!(s.len(), 24);
        assert_eq!(s, "3G58-04A1-2MDY-XZFA-VFQF");
        assert_eq!(ShortCode::parse(&s).unwrap(), c);
        // Lowercase, spaces, O for 0 and l for 1 all read the same.
        assert_eq!(ShortCode::parse("3g58 o4al 2mdy xzfa vfqf").unwrap(), c);
    }

    #[test]
    fn short_code_errors() {
        assert_eq!(ShortCode::parse("3G58-04A1"), Err(CodeError::Unreadable));
        assert_eq!(
            ShortCode::parse("3G58-04A1-2MDY-XZFA-VFQF-1"),
            Err(CodeError::Unreadable)
        );
        assert_eq!(
            ShortCode::parse("UG58-04A1-2MDY-XZFA-VFQF"),
            Err(CodeError::Unreadable)
        );
        // A first character of 4 or 5 means version 2.
        assert_eq!(
            ShortCode::parse("5G58-04A1-2MDY-XZFA-VFQF"),
            Err(CodeError::NewerVersion)
        );
    }

    #[test]
    fn qr_round_trip_and_dispatch() {
        let q = QrPayload {
            relay_url: "http://[2001:db8::1]:4433".into(),
            endpoint: [7; 32],
            direct: vec!["[2001:db8::1]:4434".parse().unwrap()],
            password: [9; 16],
        };
        let text = q.to_string();
        assert!(text.starts_with(QR_PREFIX));
        assert!(
            text.bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b':')
        );
        assert_eq!(PairingCode::parse(&text).unwrap(), PairingCode::Qr(q));
        assert_eq!(
            PairingCode::parse("POOCH:PAIR:ZZZ"),
            Err(CodeError::Unreadable)
        );
    }

    #[test]
    fn contexts_differ_by_relay_and_nameplate() {
        let base = ShortCode {
            relay: SocketAddrV4::new([10, 0, 0, 1].into(), 1),
            nameplate: 1,
            password: [0; 4],
        };
        let other_np = ShortCode {
            nameplate: 2,
            ..base
        };
        assert_ne!(
            PairingCode::Short(base).context(),
            PairingCode::Short(other_np).context()
        );
        assert_ne!(base.endpoint_secret(), other_np.endpoint_secret());
    }

    proptest! {
        #[test]
        fn short_codes_round_trip(ip in any::<u32>(), port in any::<u16>(), np in any::<u16>(), pw in any::<[u8; 4]>()) {
            let c = ShortCode { relay: SocketAddrV4::new(ip.into(), port), nameplate: np, password: pw };
            prop_assert_eq!(ShortCode::parse(&c.to_string()).unwrap(), c);
        }
    }
}
