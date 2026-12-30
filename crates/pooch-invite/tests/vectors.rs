//! Golden vectors for the invite payload (protocol-outline §14).
//!
//! These bytes are a wire format: links already sent must keep working.
//! If a vector changes, the format changed; bump [`INVITE_VERSION`].
#![allow(clippy::unwrap_used)]

use pooch_invite::{
    INVITE_VERSION, Invite, InviteError, InviteSecret, IrohDial, JoinTranscript, TransportDial,
    join_proof,
};
use pooch_wire::Hash;
use proptest::prelude::*;

struct Vector {
    name: &'static str,
    invite: Invite,
    hex: &'static str,
    link: &'static str,
}

fn vectors() -> Vec<Vector> {
    vec![
        Vector {
            name: "minimal: one Iroh endpoint, relay only, unlimited",
            invite: Invite {
                community: Hash([0x11; 32]),
                transports: vec![TransportDial::Iroh(IrohDial {
                    endpoint: [0x22; 32],
                    relays: vec!["http://192.0.2.7:4433".into()],
                    direct: Vec::new(),
                })],
                backups: Vec::new(),
                secret: InviteSecret([0x33; 16]),
                expires_at: 1_798_329_600,
                max_uses: None,
            },
            hex: "870158201111111111111111111111111111111111111111111111111111111111111111818201583b83582022222222222222222222222222222222222222222222222222222222222222228175687474703a2f2f3139322e302e322e373a34343333808050333333333333333333333333333333331a6b305500f6",
            link: "https://pooch.chat/i#hwFYIBERERERERERERERERERERERERERERERERERERERERERgYIBWDuDWCAiIiIiIiIiIiIiIiIiIiIiIiIiIiIiIiIiIiIiIiIiIoF1aHR0cDovLzE5Mi4wLjIuNzo0NDMzgIBQMzMzMzMzMzMzMzMzMzMzMxprMFUA9g",
        },
        Vector {
            name: "full: direct v4 and v6, a backup, an unknown transport, single use",
            invite: Invite {
                community: Hash([0xA1; 32]),
                transports: vec![
                    TransportDial::Iroh(IrohDial {
                        endpoint: [0xB2; 32],
                        relays: vec!["http://198.51.100.20:4433".into()],
                        direct: vec![
                            "198.51.100.20:4434".parse().unwrap(),
                            "[2001:db8::20]:4434".parse().unwrap(),
                        ],
                    }),
                    TransportDial::Unknown {
                        transport: 9,
                        body: vec![0xF6],
                    },
                ],
                backups: vec![TransportDial::Iroh(IrohDial {
                    endpoint: [0xC3; 32],
                    relays: vec!["http://203.0.113.5:4433".into()],
                    direct: Vec::new(),
                })],
                secret: InviteSecret([0xD4; 16]),
                expires_at: 1_798_329_600,
                max_uses: Some(1),
            },
            hex: "87015820a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1828201585a835820b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2817819687474703a2f2f3139382e35312e3130302e32303a343433338246c633641411525220010db80000000000000000000000201152820941f6818201583d835820c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c38177687474703a2f2f3230332e302e3131332e353a343433338050d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d41a6b30550001",
            link: "https://pooch.chat/i#hwFYIKGhoaGhoaGhoaGhoaGhoaGhoaGhoaGhoaGhoaGhoaGhgoIBWFqDWCCysrKysrKysrKysrKysrKysrKysrKysrKysrKysrKysoF4GWh0dHA6Ly8xOTguNTEuMTAwLjIwOjQ0MzOCRsYzZBQRUlIgAQ24AAAAAAAAAAAAAAAgEVKCCUH2gYIBWD2DWCDDw8PDw8PDw8PDw8PDw8PDw8PDw8PDw8PDw8PDw8PDw4F3aHR0cDovLzIwMy4wLjExMy41OjQ0MzOAUNTU1NTU1NTU1NTU1NTU1NQaazBVAAE",
        },
    ]
}

#[test]
fn golden_vectors() {
    let mut fresh = Vec::new();
    for v in vectors() {
        let bytes = v.invite.encode();
        let hex = pooch_crypto::to_hex(&bytes);
        let link = v.invite.to_link();
        if v.hex.is_empty() {
            fresh.push(format!("{}:\n  hex: {hex}\n  link: {link}", v.name));
            continue;
        }
        assert_eq!(hex, v.hex, "{}", v.name);
        assert_eq!(link, v.link, "{}", v.name);
        assert_eq!(Invite::from_link(v.link).unwrap(), v.invite, "{}", v.name);
    }
    assert!(fresh.is_empty(), "fill in:\n{}", fresh.join("\n"));
}

#[test]
fn version_is_one() {
    assert_eq!(INVITE_VERSION, 1);
}

#[test]
fn proof_vector() {
    // A join proof is BLAKE3-keyed over the transcript; pin it so the two
    // sides of a join never drift apart.
    let t = JoinTranscript {
        community: Hash([0x11; 32]),
        host_peer: [0x22; 32],
        joiner_peer: [0x44; 32],
        challenge: [0x55; 32],
        identity_genesis: b"identity genesis bytes",
        key_package: b"placeholder key package",
    };
    let p = join_proof(&InviteSecret([0x33; 16]), &t);
    assert_eq!(
        pooch_crypto::to_hex(&p.0),
        "8fa39286d1d1c2733d05c566861b87e6a56389bee48ff79ce53bf4057fa8fc35"
    );
}

#[test]
fn non_canonical_payloads_are_damaged() {
    let v = &vectors()[0];
    let mut bytes = v.invite.encode();
    // Re-encode the version (1) as a two-byte integer: same value,
    // not canonical.
    bytes.splice(1..2, [0x18, 0x01]);
    assert!(matches!(
        Invite::decode(&bytes),
        Err(InviteError::Damaged(_))
    ));
    // Trailing garbage.
    let mut more = v.invite.encode();
    more.push(0);
    assert!(matches!(
        Invite::decode(&more),
        Err(InviteError::Damaged(_))
    ));
}

proptest! {
    #[test]
    fn decode_never_panics(bytes in proptest::collection::vec(any::<u8>(), 0..300)) {
        let _ = Invite::decode(&bytes);
    }

    #[test]
    fn round_trip(
        c in any::<[u8; 32]>(),
        e in any::<[u8; 32]>(),
        s in any::<[u8; 16]>(),
        exp in any::<u64>(),
        uses in proptest::option::of(any::<u32>()),
        port in any::<u16>(),
        ip in any::<[u8; 4]>(),
    ) {
        let i = Invite {
            community: Hash(c),
            transports: vec![TransportDial::Iroh(IrohDial {
                endpoint: e,
                relays: vec![format!("http://{}.{}.{}.{}:{port}", ip[0], ip[1], ip[2], ip[3])],
                direct: vec![std::net::SocketAddr::from((ip, port))],
            })],
            backups: Vec::new(),
            secret: InviteSecret(s),
            expires_at: exp,
            max_uses: uses,
        };
        prop_assert_eq!(Invite::from_link(&i.to_link()).unwrap(), i);
    }
}
