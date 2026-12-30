//! # pooch-invite
//!
//! Invite links and joining (protocol-outline §2, §14; threat-model §6.13).
//!
//! ## The link
//!
//! `https://pooch.chat/i#<payload>`. The payload sits in the URL
//! **fragment**, which browsers never send to a server, so pooch.chat never
//! sees it. The payload is the base64url (no padding) of a deterministic
//! CBOR array ([`Invite::encode`]):
//!
//! ```text
//! invite    = [ 1,                       ; version
//!               community: bstr .size 32,
//!               transports: [* dial],    ; how to reach the host, in order
//!               backups: [* dial],       ; backup servers (none yet)
//!               secret: bstr .size 16,   ; the invite secret
//!               expires_at: uint,        ; Unix seconds
//!               max_uses: uint / null ]  ; null = until it expires
//! dial      = [ transport: uint, bytes ] ; 1 = Iroh, see IrohDial
//! ```
//!
//! Everything needed to connect is in the link: no lookup service (§2).
//! An unknown transport is kept and skipped, so later transports (Veilid,
//! I2P) don't break older apps.
//!
//! ## Proving the secret
//!
//! The joiner never sends the secret. Both sides derive from it:
//!
//! - the **invite ID**, `derive_key("pooch invite id v1", secret)[..16]`,
//!   which the joiner sends so the host can find the invite;
//! - the **proof key**, `derive_key("pooch invite proof v1", secret)`,
//!   which the host stores instead of the secret.
//!
//! The host sends a fresh 32-byte challenge; the joiner answers with a
//! BLAKE3 keyed-hash MAC under the proof key over the transcript
//! ([`JoinTranscript`]): community, both transport identities, the
//! challenge, and hashes of the joiner's identity genesis and key package.
//! The secret is 128 random bits, so there is nothing to guess offline,
//! and the channel is already authenticated to the host's endpoint ID from
//! the link, so a PAKE would add nothing here. Binding the genesis and key
//! package into the MAC means nobody can swap them in transit.
//!
//! See [`record`] for the host's side: expiry, use counts, refusals.

mod dial;
pub mod record;

use core::fmt;

use pooch_crypto::{Mac, derive_key, hash_blake3, mac};
use pooch_wire::codec::{Dec, Enc, decode_canonical};
use pooch_wire::{CommunityId, Hash, WireError};

pub use dial::{IrohDial, TransportDial};

/// The link prefix. The payload follows the `#`.
pub const LINK_PREFIX: &str = "https://pooch.chat/i#";
/// The payload version this build writes and reads.
pub const INVITE_VERSION: u64 = 1;
/// Default lifetime of an invite: 7 days (threat-model Decisions item 6).
pub const DEFAULT_LIFETIME_SECS: u64 = 7 * 24 * 60 * 60;

/// Most transports or backups in one link.
const MAX_DIALS: u64 = 8;

/// The invite secret: 128 random bits.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct InviteSecret(pub [u8; 16]);

impl fmt::Debug for InviteSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("InviteSecret(..)")
    }
}

/// The invite ID the joiner sends (derived from the secret).
pub type InviteId = [u8; 16];

impl InviteSecret {
    /// A fresh random secret.
    pub fn generate() -> Result<InviteSecret, pooch_crypto::RandomError> {
        pooch_crypto::random_bytes::<16>().map(InviteSecret)
    }

    /// The ID the host files this invite under.
    pub fn id(&self) -> InviteId {
        let k = derive_key("pooch invite id v1", &self.0);
        let mut id = [0u8; 16];
        id.copy_from_slice(&k[..16]);
        id
    }

    /// The key the joiner proves possession with; the host stores this,
    /// not the secret.
    pub fn proof_key(&self) -> [u8; 32] {
        derive_key("pooch invite proof v1", &self.0)
    }
}

/// Whether a community is Direct or Private (the fourth setup question).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommunityMode {
    /// Direct (Iroh): fastest; members and host see each other's IPs.
    Direct,
    /// Private (Veilid): hides IPs. Not built yet.
    Private,
}

/// Default invite policy for a mode (threat-model Decisions item 6):
/// 7 days; single use in Private communities, unlimited in Direct.
pub fn default_policy(mode: CommunityMode) -> (u64, Option<u32>) {
    match mode {
        CommunityMode::Direct => (DEFAULT_LIFETIME_SECS, None),
        CommunityMode::Private => (DEFAULT_LIFETIME_SECS, Some(1)),
    }
}

/// A decoded invite.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Invite {
    /// The community ID (hash of its genesis).
    pub community: CommunityId,
    /// How to reach the host, in order of preference.
    pub transports: Vec<TransportDial>,
    /// Backup servers (room for the server list; empty in spike 3).
    pub backups: Vec<TransportDial>,
    /// The secret.
    pub secret: InviteSecret,
    /// Expiry, Unix seconds.
    pub expires_at: u64,
    /// Uses allowed; `None` = unlimited until expiry.
    pub max_uses: Option<u32>,
}

/// Why an invite link could not be used. Every variant has a plain
/// message ([`fmt::Display`]) with one thing to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InviteError {
    /// Not a Pooch invite link at all.
    NotAnInvite,
    /// The link is cut short or altered.
    Damaged(String),
    /// Made by a newer Pooch.
    NewerVersion(u64),
    /// Past its expiry (checked against this device's clock; the host
    /// checks again).
    Expired {
        /// When it expired, Unix seconds.
        at: u64,
    },
    /// Offers no transport this build can use.
    NoUsableTransport,
}

impl InviteError {
    /// A stable code for diagnostics.
    pub fn code(&self) -> &'static str {
        match self {
            InviteError::NotAnInvite => "invite.not_an_invite",
            InviteError::Damaged(_) => "invite.damaged",
            InviteError::NewerVersion(_) => "invite.newer_version",
            InviteError::Expired { .. } => "invite.expired",
            InviteError::NoUsableTransport => "invite.no_transport",
        }
    }
}

impl fmt::Display for InviteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            InviteError::NotAnInvite => f.write_str(
                "That doesn't look like a Pooch invite link. Ask the person who invited you to send it again.",
            ),
            InviteError::Damaged(_) => f.write_str(
                "This invite link is damaged; part of it may be missing. Copy the whole link again, or ask for a new one.",
            ),
            InviteError::NewerVersion(_) => f.write_str(
                "This invite was made by a newer version of Pooch. Update Pooch, then try the link again.",
            ),
            InviteError::Expired { at } => write!(
                f,
                "This invite link expired {}. Ask whoever sent it for a new one.",
                describe_past(*at)
            ),
            InviteError::NoUsableTransport => f.write_str(
                "This invite uses a way of connecting this version of Pooch doesn't have. Update Pooch, then try again.",
            ),
        }
    }
}

impl std::error::Error for InviteError {}

/// "on 2026-12-20" style date for a Unix time (UTC), without a date crate.
pub fn describe_past(unix_secs: u64) -> String {
    let (y, m, d) = civil_from_days((unix_secs / 86_400) as i64);
    format!("on {y:04}-{m:02}-{d:02}")
}

/// Days since 1970-01-01 to a (year, month, day) in the proleptic Gregorian
/// calendar (Howard Hinnant's algorithm).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

fn write_dials(e: &mut Enc, dials: &[TransportDial]) {
    e.array(dials.len() as u64);
    for d in dials {
        d.write(e);
    }
}

fn read_dials(d: &mut Dec<'_>) -> Result<Vec<TransportDial>, WireError> {
    let n = d.array_any()?;
    if n > MAX_DIALS {
        return Err(WireError::Shape(format!("too many dial entries ({n})")));
    }
    (0..n).map(|_| TransportDial::read(d)).collect()
}

impl Invite {
    /// The canonical payload bytes.
    pub fn encode(&self) -> Vec<u8> {
        let mut e = Enc::new();
        e.array(7).u64(INVITE_VERSION).hash(&self.community);
        write_dials(&mut e, &self.transports);
        write_dials(&mut e, &self.backups);
        e.bytes(&self.secret.0).u64(self.expires_at);
        e.opt(&self.max_uses, |e, n| {
            e.u64(u64::from(*n));
        });
        e.into_bytes()
    }

    /// Decodes payload bytes, strictly (canonical encoding only).
    pub fn decode(bytes: &[u8]) -> Result<Invite, InviteError> {
        // Read the version first, so a newer payload gets the right error.
        let mut peek = Dec::new(bytes);
        if peek.array_any().is_ok()
            && let Ok(v) = peek.u64()
            && v != INVITE_VERSION
        {
            return Err(InviteError::NewerVersion(v));
        }
        decode_canonical(
            bytes,
            |d| {
                d.array_of(7)?;
                d.u64()?; // version, checked above
                let community = d.hash()?;
                let transports = read_dials(d)?;
                let backups = read_dials(d)?;
                let s = d.bytes()?;
                let secret = <[u8; 16]>::try_from(s)
                    .map(InviteSecret)
                    .map_err(|_| WireError::Shape("secret must be 16 bytes".into()))?;
                let expires_at = d.u64()?;
                let max_uses = d.opt(|d| d.u32())?;
                Ok(Invite {
                    community,
                    transports,
                    backups,
                    secret,
                    expires_at,
                    max_uses,
                })
            },
            Invite::encode,
        )
        .map_err(|e| InviteError::Damaged(e.to_string()))
    }

    /// The full link.
    pub fn to_link(&self) -> String {
        format!(
            "{LINK_PREFIX}{}",
            data_encoding::BASE64URL_NOPAD.encode(&self.encode())
        )
    }

    /// Parses a link. Accepts the link with or without `https://`, and
    /// surrounding whitespace (links get copied out of chat apps).
    pub fn from_link(link: &str) -> Result<Invite, InviteError> {
        let link = link.trim();
        let rest = link
            .strip_prefix("https://")
            .or_else(|| link.strip_prefix("http://"))
            .unwrap_or(link);
        let payload = rest
            .strip_prefix("pooch.chat/i#")
            .ok_or(InviteError::NotAnInvite)?;
        let bytes = data_encoding::BASE64URL_NOPAD
            .decode(payload.as_bytes())
            .map_err(|e| InviteError::Damaged(e.to_string()))?;
        Invite::decode(&bytes)
    }

    /// Fails with [`InviteError::Expired`] if `now` (Unix seconds) is past
    /// the expiry.
    pub fn check_fresh(&self, now: u64) -> Result<(), InviteError> {
        if now >= self.expires_at {
            Err(InviteError::Expired {
                at: self.expires_at,
            })
        } else {
            Ok(())
        }
    }

    /// The first Iroh dial info, if any.
    pub fn iroh(&self) -> Option<&IrohDial> {
        self.transports.iter().find_map(|t| match t {
            TransportDial::Iroh(i) => Some(i),
            TransportDial::Unknown { .. } => None,
        })
    }
}

/// Everything the join proof covers.
#[derive(Clone, Copy, Debug)]
pub struct JoinTranscript<'a> {
    /// The community.
    pub community: CommunityId,
    /// The host's transport identity (Iroh endpoint ID).
    pub host_peer: [u8; 32],
    /// The joiner's transport identity.
    pub joiner_peer: [u8; 32],
    /// The host's fresh challenge.
    pub challenge: [u8; 32],
    /// The joiner's encoded `identity_genesis` entry.
    pub identity_genesis: &'a [u8],
    /// The joiner's encoded `key_package` key-log entry (spike 4: a real
    /// MLS KeyPackage, so the proof binds it).
    pub key_package: &'a [u8],
}

impl JoinTranscript<'_> {
    /// The bytes the MAC covers.
    pub fn encode(&self) -> Vec<u8> {
        let mut e = Enc::new();
        e.array(7)
            .str("pooch join v1")
            .hash(&self.community)
            .bytes(&self.host_peer)
            .bytes(&self.joiner_peer)
            .bytes(&self.challenge)
            .hash(&hash_blake3(self.identity_genesis))
            .hash(&hash_blake3(self.key_package));
        e.into_bytes()
    }
}

/// The joiner's proof: a MAC under the invite's proof key.
pub fn join_proof(secret: &InviteSecret, t: &JoinTranscript<'_>) -> Mac {
    mac(&secret.proof_key(), &t.encode())
}

/// The host's check, with the stored proof key.
pub fn verify_join_proof(proof_key: &[u8; 32], t: &JoinTranscript<'_>, proof: &Mac) -> bool {
    pooch_crypto::verify_mac(proof_key, &t.encode(), proof)
}

/// A community ID as hex (for display and directory names).
pub fn community_hex(c: &Hash) -> String {
    c.to_hex()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Invite {
        Invite {
            community: Hash([3; 32]),
            transports: vec![TransportDial::Iroh(IrohDial {
                endpoint: [9; 32],
                relays: vec!["http://192.0.2.10:7787".into()],
                direct: vec!["192.0.2.10:7788".parse().unwrap()],
            })],
            backups: Vec::new(),
            secret: InviteSecret([5; 16]),
            expires_at: 1_767_225_600,
            max_uses: None,
        }
    }

    #[test]
    fn link_round_trips() {
        let i = sample();
        let link = i.to_link();
        assert!(link.starts_with(LINK_PREFIX));
        assert_eq!(Invite::from_link(&link).unwrap(), i);
        assert_eq!(
            Invite::from_link(&format!("  {}\n", link.trim_start_matches("https://"))).unwrap(),
            i
        );
    }

    #[test]
    fn errors_are_plain() {
        assert_eq!(
            Invite::from_link("https://example.com/i#abc"),
            Err(InviteError::NotAnInvite)
        );
        let link = sample().to_link();
        let cut = &link[..link.len() - 10];
        let e = Invite::from_link(cut).unwrap_err();
        assert_eq!(e.code(), "invite.damaged");
        assert!(e.to_string().contains("damaged"));
        assert!(!e.to_string().contains("CBOR"));
    }

    #[test]
    fn expiry() {
        let i = sample();
        assert!(i.check_fresh(i.expires_at - 1).is_ok());
        let e = i.check_fresh(i.expires_at).unwrap_err();
        assert_eq!(
            e.to_string(),
            "This invite link expired on 2026-01-01. Ask whoever sent it for a new one."
        );
    }

    #[test]
    fn newer_versions_are_named() {
        let mut bytes = sample().encode();
        bytes[1] = 2; // version 2
        assert_eq!(Invite::decode(&bytes), Err(InviteError::NewerVersion(2)));
    }

    #[test]
    fn policy_defaults() {
        assert_eq!(
            default_policy(CommunityMode::Direct),
            (DEFAULT_LIFETIME_SECS, None)
        );
        assert_eq!(
            default_policy(CommunityMode::Private),
            (DEFAULT_LIFETIME_SECS, Some(1))
        );
    }

    #[test]
    fn proof_binds_everything() {
        let s = InviteSecret([7; 16]);
        let base = JoinTranscript {
            community: Hash([1; 32]),
            host_peer: [2; 32],
            joiner_peer: [3; 32],
            challenge: [4; 32],
            identity_genesis: b"genesis",
            key_package: b"kp",
        };
        let p = join_proof(&s, &base);
        assert!(verify_join_proof(&s.proof_key(), &base, &p));
        let variants = [
            JoinTranscript {
                community: Hash([9; 32]),
                ..base
            },
            JoinTranscript {
                host_peer: [9; 32],
                ..base
            },
            JoinTranscript {
                joiner_peer: [9; 32],
                ..base
            },
            JoinTranscript {
                challenge: [9; 32],
                ..base
            },
            JoinTranscript {
                identity_genesis: b"other",
                ..base
            },
            JoinTranscript {
                key_package: b"other",
                ..base
            },
        ];
        for v in variants {
            assert!(!verify_join_proof(&s.proof_key(), &v, &p));
        }
        let wrong = InviteSecret([8; 16]);
        assert!(!verify_join_proof(&wrong.proof_key(), &base, &p));
        assert_ne!(s.id(), wrong.id());
        assert_ne!(s.id()[..], s.proof_key()[..16]);
    }

    #[test]
    fn dates() {
        assert_eq!(describe_past(0), "on 1970-01-01");
        assert_eq!(describe_past(1_766_188_800), "on 2025-12-20");
        assert_eq!(describe_past(1_797_724_800), "on 2026-12-20");
        assert_eq!(describe_past(951_782_400), "on 2000-02-29");
    }
}
