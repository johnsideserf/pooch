//! Adding a device (protocol-outline §4.2), over Iroh.
//!
//! The old device opens a one-time Iroh endpoint on the community relay
//! and shows a code (and a QR of it). The new device dials that endpoint
//! through the same relay and they run the SPAKE2 handshake from
//! `pooch-pairing`. After the person confirms the emoji on the old device:
//!
//! 1. old → new: **offer**, the communities this identity is in;
//! 2. new → old: **keys**, a fresh device key per community (so the new
//!    device is not linkable across communities by its key);
//! 3. the old device signs `device_add` in every community's membership
//!    chain and waits until each server acknowledges it;
//! 4. old → new: **bundle**, how to reach each server;
//! 5. the new device signs in to each server as the added device and
//!    syncs.
//!
//! Any failure ends the run; the code works once.

use std::net::{IpAddr, SocketAddrV4};
use std::path::Path;
use std::time::{Duration, Instant};

use pooch_crypto::{PublicKey, SigningKey};
use pooch_pairing::{NewDevice, OldDevice, PairError, PairingCode, QrPayload, ShortCode, sas};
use pooch_store::paths;
use pooch_transport::{DialInfo, Frame, PeerId, Transport, TransportEvent};
use pooch_transport_iroh::{DialAddr, IrohConfig, IrohTransport, endpoint_id};
use pooch_wire::WireError;
use pooch_wire::codec::{Dec, Enc, decode_canonical};
use pooch_wire::{CommunityId, Hash, IdentityId};

use crate::error::CoreError;
use crate::net::{Session, enroll_device};
use crate::profile::{NewKeys, ServerInfo, parse_hash, read_config};
use crate::setup::my_communities;

/// How long the old device waits for the new one.
pub const PAIR_WAIT: Duration = Duration::from_secs(600);
const STEP_WAIT: Duration = Duration::from_secs(60);

/// A code ready to show.
#[derive(Clone, Debug)]
pub struct ShownCode {
    /// What to type: the short code, or the long `POOCH:PAIR:` code.
    pub code: String,
    /// What the QR encodes (the same text).
    pub qr: String,
    /// True for a 20-character short code.
    pub short: bool,
}

/// One community in the bundle.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Grant {
    community: CommunityId,
    name: String,
    identity: IdentityId,
    server: ServerInfo,
}

/// What a finished device add did.
#[derive(Clone, Debug)]
pub struct DeviceAddReport {
    /// The new device's name.
    pub device_name: String,
    /// Communities it was added to.
    pub communities: Vec<String>,
    /// Those of them in which other devices were added or removed since you
    /// last looked (spike 16).
    pub changed: Vec<String>,
}

/// What a finished device link did.
#[derive(Clone, Debug)]
pub struct DeviceLinkReport {
    /// Communities this device is now in.
    pub communities: Vec<String>,
}

fn wire(e: WireError) -> CoreError {
    CoreError::Pair(PairError::Malformed(e.to_string()))
}

fn enc_hello(name: &str) -> Vec<u8> {
    let mut e = Enc::new();
    e.array(2).u64(1).str(name);
    e.into_bytes()
}

fn dec_hello(b: &[u8]) -> Result<String, CoreError> {
    decode_canonical(
        b,
        |d| {
            d.array_of(2)?;
            d.u64()?;
            d.str()
        },
        |s: &String| enc_hello(s),
    )
    .map_err(wire)
}

fn enc_offer(cs: &[CommunityId]) -> Vec<u8> {
    let mut e = Enc::new();
    e.array(2).u64(1);
    e.list(cs, |e, c| {
        e.hash(c);
    });
    e.into_bytes()
}

fn dec_offer(b: &[u8]) -> Result<Vec<CommunityId>, CoreError> {
    decode_canonical(
        b,
        |d| {
            d.array_of(2)?;
            d.u64()?;
            d.list(|d| d.hash())
        },
        |v: &Vec<CommunityId>| enc_offer(v),
    )
    .map_err(wire)
}

fn enc_keys(ks: &[(CommunityId, PublicKey)]) -> Vec<u8> {
    let mut e = Enc::new();
    e.array(2).u64(1);
    e.list(ks, |e, (c, k)| {
        e.array(2).hash(c).key(k);
    });
    e.into_bytes()
}

fn dec_keys(b: &[u8]) -> Result<Vec<(CommunityId, PublicKey)>, CoreError> {
    decode_canonical(
        b,
        |d| {
            d.array_of(2)?;
            d.u64()?;
            d.list(|d: &mut Dec<'_>| {
                d.array_of(2)?;
                Ok((d.hash()?, d.key()?))
            })
        },
        |v: &Vec<(CommunityId, PublicKey)>| enc_keys(v),
    )
    .map_err(wire)
}

fn enc_bundle(gs: &[Grant]) -> Vec<u8> {
    let mut e = Enc::new();
    e.array(2).u64(1);
    e.list(gs, |e, g| {
        e.array(7)
            .hash(&g.community)
            .str(&g.name)
            .hash(&g.identity)
            .str(&g.server.endpoint);
        e.list(&g.server.relays, |e, r| {
            e.str(r);
        });
        e.list(&g.server.direct, |e, r| {
            e.str(r);
        });
        e.str(&g.server.statement_key);
    });
    e.into_bytes()
}

fn dec_bundle(b: &[u8]) -> Result<Vec<Grant>, CoreError> {
    decode_canonical(
        b,
        |d| {
            d.array_of(2)?;
            d.u64()?;
            d.list(|d: &mut Dec<'_>| {
                d.array_of(7)?;
                Ok(Grant {
                    community: d.hash()?,
                    name: d.str()?,
                    identity: d.hash()?,
                    server: ServerInfo {
                        endpoint: d.str()?,
                        relays: d.list(|d| d.str())?,
                        direct: d.list(|d| d.str())?,
                        statement_key: d.str()?,
                    },
                })
            })
        },
        |v: &Vec<Grant>| enc_bundle(v),
    )
    .map_err(wire)
}

/// Makes a code for a relay URL: a short code when the relay has an IPv4
/// address, otherwise the long code. Returns the code and the one-time
/// endpoint secret.
pub fn make_code(relay_url: &str) -> Result<(PairingCode, [u8; 32]), CoreError> {
    let random = |_: ()| pooch_crypto::random_bytes::<32>().map_err(|_| CoreError::NoRandomness);
    let v4 = relay_url
        .strip_prefix("http://")
        .and_then(|h| h.trim_end_matches('/').parse::<SocketAddrV4>().ok());
    if let Some(relay) = v4 {
        let r = random(())?;
        let short = ShortCode {
            relay,
            nameplate: u16::from_be_bytes([r[0], r[1]]),
            password: [r[2], r[3], r[4], r[5]],
        };
        let secret = short.endpoint_secret();
        return Ok((PairingCode::Short(short), secret));
    }
    let secret = random(())?;
    let pw = random(())?;
    let mut password = [0u8; 16];
    password.copy_from_slice(&pw[..16]);
    Ok((
        PairingCode::Qr(QrPayload {
            relay_url: relay_url.into(),
            endpoint: endpoint_id(&secret),
            direct: Vec::new(),
            password,
        }),
        secret,
    ))
}

async fn next_frame(
    net: &mut IrohTransport,
    peer: Option<PeerId>,
    limit: Duration,
    what: &'static str,
) -> Result<(PeerId, Vec<u8>), CoreError> {
    let start = Instant::now();
    loop {
        let left = limit
            .checked_sub(start.elapsed())
            .ok_or(CoreError::Timeout(what))?;
        match tokio::time::timeout(left, net.next_event()).await {
            Err(_) => return Err(CoreError::Timeout(what)),
            Ok(None) => return Err(CoreError::Network("pairing connection closed".into())),
            Ok(Some(TransportEvent::Frame { from, frame })) => {
                if peer.is_none_or(|p| p == from) {
                    return Ok((from, frame.into_bytes()));
                }
            }
            Ok(Some(TransportEvent::PeerGone { peer: p, .. })) if Some(p) == peer => {
                return Err(CoreError::Network("the other device disconnected".into()));
            }
            Ok(Some(_)) => {}
        }
    }
}

fn send(net: &mut IrohTransport, to: &PeerId, bytes: Vec<u8>) -> Result<(), CoreError> {
    let f = Frame::new(bytes).map_err(|e| CoreError::Network(e.to_string()))?;
    net.send(to, f)
        .map_err(|e| CoreError::Network(e.to_string()))
}

/// The old device's side: shows a code, pairs, asks the person to compare
/// emoji, signs `device_add` everywhere, and hands over the bundle.
pub async fn device_add(
    data: &Path,
    wait: Duration,
    show: impl FnOnce(&ShownCode),
    confirm: impl FnOnce(&str, &str) -> bool,
) -> Result<DeviceAddReport, CoreError> {
    let communities = my_communities(data)?;
    let first = communities
        .first()
        .ok_or_else(|| CoreError::NoProfile(data.to_path_buf()))?;
    let cfg = read_config(&paths::me_dir(data, first))?;
    let relay_url = cfg
        .server
        .relays
        .first()
        .cloned()
        .ok_or_else(|| CoreError::corrupt("profile.json", "no relay"))?;
    let (code, secret) = make_code(&relay_url)?;
    let mut net = IrohTransport::bind(IrohConfig::new(secret, Some(relay_url)))
        .await
        .map_err(|e| CoreError::Network(e.to_string()))?;
    let _ = tokio::time::timeout(Duration::from_secs(5), net.online()).await;
    let text = match &code {
        PairingCode::Short(s) => s.to_string(),
        PairingCode::Qr(q) => q.to_string(),
    };
    show(&ShownCode {
        code: text.clone(),
        qr: text,
        short: matches!(code, PairingCode::Short(_)),
    });
    let result = old_side(data, &communities, &code, &mut net, wait, confirm).await;
    // Let the last frame leave before closing.
    tokio::time::sleep(Duration::from_millis(300)).await;
    net.shutdown().await;
    result
}

async fn old_side(
    data: &Path,
    communities: &[String],
    code: &PairingCode,
    net: &mut IrohTransport,
    wait: Duration,
    confirm: impl FnOnce(&str, &str) -> bool,
) -> Result<DeviceAddReport, CoreError> {
    let mut old = OldDevice::new(code);
    let (peer, msg1) = next_frame(net, None, wait, "the new device").await?;
    let msg2 = old.on_msg1(&msg1)?;
    send(net, &peer, msg2)?;
    // The new device checks our confirmation first; if the code was
    // mistyped it hangs up here, so say that rather than "network error".
    let (_, msg3) = next_frame(net, Some(peer), STEP_WAIT, "the new device")
        .await
        .map_err(|e| match e {
            CoreError::Network(_) => PairError::CodeMismatch.into(),
            e => e,
        })?;
    let hello = old.on_msg3(&msg3)?;
    let device_name = dec_hello(&hello)?;
    let emoji = old.sas().ok_or(PairError::OutOfOrder)?;
    if !confirm(&device_name, &sas::render(&emoji)) {
        old.finish();
        return Err(PairError::EmojiMismatch.into());
    }
    let ids: Vec<CommunityId> = communities.iter().filter_map(|h| parse_hash(h)).collect();
    send(net, &peer, old.seal(&enc_offer(&ids))?)?;
    let (_, keys_ct) = next_frame(net, Some(peer), STEP_WAIT, "the new device").await?;
    let keys = dec_keys(&old.open(&keys_ct)?)?;
    let mut grants = Vec::new();
    let mut names = Vec::new();
    let mut changed = Vec::new();
    for (community, device) in keys {
        if !ids.contains(&community) {
            continue;
        }
        let dir = paths::me_dir(data, &community.to_hex());
        let mut s = Session::open(&dir, STEP_WAIT).await?;
        s.wait_synced(STEP_WAIT).await?;
        let id = s.core.add_device(device)?;
        s.wait_acked(id, STEP_WAIT).await?;
        s.core.name_device(&device, &device_name)?;
        let cfg = s.core.profile().config.clone();
        if !s.core.device_news().is_empty() {
            changed.push(cfg.community_name.clone());
        }
        grants.push(Grant {
            community,
            name: cfg.community_name.clone(),
            identity: cfg.identity_id()?,
            server: cfg.server.clone(),
        });
        names.push(cfg.community_name);
        s.close().await;
    }
    send(net, &peer, old.seal(&enc_bundle(&grants))?)?;
    old.finish();
    Ok(DeviceAddReport {
        device_name,
        communities: names,
        changed,
    })
}

/// The new device's side: dials the old device with the code, shows the
/// emoji, makes keys, and signs in to every community it is given.
pub async fn device_link(
    data: &Path,
    code_text: &str,
    device_name: &str,
    show_emoji: impl FnOnce(&str),
    limit: Duration,
) -> Result<DeviceLinkReport, CoreError> {
    let code = PairingCode::parse(code_text)?;
    let relay = code.relay_url();
    let endpoint = code.endpoint(endpoint_id);
    let secret = pooch_crypto::random_bytes::<32>().map_err(|_| CoreError::NoRandomness)?;
    let mut net = IrohTransport::bind(IrohConfig::new(secret, Some(relay.clone())))
        .await
        .map_err(|e| CoreError::Network(e.to_string()))?;
    let _ = tokio::time::timeout(Duration::from_secs(5), net.online()).await;
    let peer = PeerId(endpoint);
    net.connect(&DialInfo {
        peer,
        addr: DialAddr {
            relay: Some(relay),
            direct: code.direct().to_vec(),
        }
        .encode(),
    })
    .map_err(|e| CoreError::Network(e.to_string()))?;
    let result = new_side(data, &code, device_name, &mut net, peer, show_emoji, limit).await;
    net.shutdown().await;
    result
}

async fn new_side(
    data: &Path,
    code: &PairingCode,
    device_name: &str,
    net: &mut IrohTransport,
    peer: PeerId,
    show_emoji: impl FnOnce(&str),
    limit: Duration,
) -> Result<DeviceLinkReport, CoreError> {
    // Wait for the connection.
    let start = Instant::now();
    loop {
        let left = limit
            .checked_sub(start.elapsed())
            .ok_or(CoreError::Timeout("your other device"))?;
        match tokio::time::timeout(left, net.next_event()).await {
            Ok(Some(TransportEvent::PeerUp { peer: p, .. })) if p == peer => break,
            Ok(Some(TransportEvent::PeerGone { peer: p, .. })) if p == peer => {
                return Err(CoreError::Cannot(
                    "Pooch couldn't reach your other device.".into(),
                    "Check the code, and that it is still showing on the other device. Then try again.",
                ));
            }
            Ok(Some(_)) => {}
            Ok(None) | Err(_) => return Err(CoreError::Timeout("your other device")),
        }
    }
    let (mut new, msg1) = NewDevice::start(code);
    send(net, &peer, msg1)?;
    let (_, msg2) = next_frame(net, Some(peer), STEP_WAIT, "your other device").await?;
    let msg3 = new.on_msg2(&msg2, &enc_hello(device_name))?;
    send(net, &peer, msg3)?;
    let emoji = new.sas().ok_or(PairError::OutOfOrder)?;
    show_emoji(&sas::render(&emoji));
    let (_, offer_ct) = next_frame(
        net,
        Some(peer),
        PAIR_WAIT,
        "you to confirm on your other device",
    )
    .await?;
    let offer = dec_offer(&new.open(&offer_ct)?)?;
    let mut keys = Vec::new();
    let mut new_keys = Vec::new();
    for c in &offer {
        if paths::me_dir(data, &c.to_hex())
            .join("profile.json")
            .exists()
        {
            return Err(CoreError::AlreadyExists(paths::me_dir(data, &c.to_hex())));
        }
        let k = NewKeys::generate()?;
        keys.push((*c, SigningKey::from_seed(k.device).public()));
        new_keys.push((*c, k));
    }
    send(net, &peer, new.seal(&enc_keys(&keys))?)?;
    let (_, bundle_ct) = next_frame(
        net,
        Some(peer),
        STEP_WAIT * 4,
        "your other device to add this one",
    )
    .await?;
    let grants = dec_bundle(&new.open(&bundle_ct)?)?;
    let mut names = Vec::new();
    for g in grants {
        let Some((_, k)) = new_keys.iter().find(|(c, _)| *c == g.community) else {
            continue;
        };
        let dir = paths::me_dir(data, &g.community.to_hex());
        let mut s = enroll_device(
            &dir,
            g.server.clone(),
            g.identity,
            g.community,
            *k,
            device_name,
            STEP_WAIT,
        )
        .await?;
        s.wait_synced(STEP_WAIT).await?;
        names.push(g.name);
        s.close().await;
    }
    Ok(DeviceLinkReport { communities: names })
}

/// For tests: the hex of a hash.
pub fn hex(h: &Hash) -> String {
    h.to_hex()
}

/// Whether a relay URL fits a short code.
pub fn fits_short_code(relay_url: &str) -> bool {
    relay_url
        .strip_prefix("http://")
        .and_then(|h| h.trim_end_matches('/').parse::<std::net::SocketAddr>().ok())
        .is_some_and(|a| matches!(a.ip(), IpAddr::V4(_)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_messages_round_trip() {
        assert_eq!(dec_hello(&enc_hello("laptop")).unwrap(), "laptop");
        let cs = vec![Hash([1; 32]), Hash([2; 32])];
        assert_eq!(dec_offer(&enc_offer(&cs)).unwrap(), cs);
        let ks = vec![(Hash([1; 32]), PublicKey([3; 32]))];
        assert_eq!(dec_keys(&enc_keys(&ks)).unwrap(), ks);
        let gs = vec![Grant {
            community: Hash([1; 32]),
            name: "pack".into(),
            identity: Hash([4; 32]),
            server: ServerInfo {
                endpoint: "ab".repeat(32),
                relays: vec!["http://127.0.0.1:1".into()],
                direct: vec!["127.0.0.1:2".into()],
                statement_key: "cd".repeat(32),
            },
        }];
        assert_eq!(dec_bundle(&enc_bundle(&gs)).unwrap(), gs);
    }

    #[test]
    fn codes_pick_the_short_form_for_ipv4() {
        let (c, s) = make_code("http://127.0.0.1:4433").unwrap();
        let PairingCode::Short(short) = &c else {
            panic!("expected a short code")
        };
        assert_eq!(short.endpoint_secret(), s);
        assert!(fits_short_code("http://127.0.0.1:4433"));
        let (c, s) = make_code("http://[::1]:4433").unwrap();
        let PairingCode::Qr(q) = &c else {
            panic!("expected a long code")
        };
        assert_eq!(q.endpoint, endpoint_id(&s));
        assert!(!fits_short_code("http://relay.example:4433"));
    }
}
