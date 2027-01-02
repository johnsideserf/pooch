//! Creating profiles: a new community (host + the owner's own member
//! profile), a member or agent that just joined, a linked device.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};

use pooch_crypto::{PublicKey, SigningKey};
use pooch_invite::IrohDial;
use pooch_log::CommunityStore;
use pooch_store::paths;
use pooch_transport::{DialInfo, PeerId};
use pooch_transport_iroh::{DialAddr, endpoint_id};
use pooch_wire::body::Body;
use pooch_wire::{CommunityId, SignedEntry};

use crate::entries::{found_community, now_ms};
use crate::error::CoreError;
use crate::member::Welcomed;
use crate::profile::{
    AgentConfig, HostConfig, NewKeys, Profile, ProfileConfig, ProfileKind, ServerInfo, Settings,
    VERSION, parse_hex32,
};

/// The setup answers and network choices for a new community.
#[derive(Clone, Debug)]
pub struct HostSetup {
    /// Community name.
    pub name: String,
    /// The setup answers.
    pub settings: Settings,
    /// IP to bind ("0.0.0.0" normally).
    pub bind_ip: IpAddr,
    /// Relay TCP port; 0 picks a free one (then kept).
    pub relay_port: u16,
    /// QUIC UDP port; 0 picks a free one (then kept).
    pub quic_port: u16,
    /// Try the router's port mapping.
    pub port_mapping: bool,
    /// A member-run backup relay URL.
    pub backup_relay: Option<String>,
    /// The owner's device name.
    pub device_name: String,
    /// The owner's display name in the community (spike 7), signed into
    /// the founding entries; `None` leaves the key-derived name.
    pub owner_name: Option<String>,
}

/// A community just created on disk.
#[derive(Debug)]
pub struct Created {
    /// The community ID.
    pub community: CommunityId,
    /// The host profile directory.
    pub host_dir: PathBuf,
    /// The owner's member profile directory.
    pub me_dir: PathBuf,
}

impl Created {
    /// The owner's recovery code, to show it once before the community runs
    /// (spike 17). Later it is
    /// [`crate::member::MemberCore::code_to_save`].
    pub fn code_to_save(&self) -> Result<pooch_auth::RecoveryCode, CoreError> {
        crate::recovery::new_owners_code(&self.me_dir)
    }

    /// The owner has saved the code, and proves it with two of its groups.
    /// It isn't on this computer after this. Before it, the server makes no
    /// invite links. Later it is
    /// [`crate::member::MemberCore::confirm_code`].
    pub fn code_saved(&self, answers: &[(usize, &str)]) -> Result<(), CoreError> {
        crate::recovery::note_saved(&self.me_dir, &self.host_dir, answers)
    }
}

/// The ports to choose from. The system gives those from 32768 (Linux) or
/// 49152 (Windows, macOS) to whatever program connects somewhere, and the
/// server is to have the same one for years.
const PORTS: std::ops::Range<u16> = 20_000..32_768;

/// A port that nobody has right now, from [`PORTS`]; any free one if a
/// hundred of those are taken.
fn free_port(ip: IpAddr, tcp: bool) -> Result<u16, CoreError> {
    let try_port = |port: u16| {
        let addr = SocketAddr::new(ip, port);
        if tcp {
            std::net::TcpListener::bind(addr).and_then(|l| l.local_addr())
        } else {
            std::net::UdpSocket::bind(addr).and_then(|s| s.local_addr())
        }
    };
    for _ in 0..100 {
        let r = pooch_crypto::random_bytes().map_err(|e| CoreError::Network(e.to_string()))?;
        let port = PORTS.start + u16::from_be_bytes(r) % (PORTS.end - PORTS.start);
        if try_port(port).is_ok() {
            return Ok(port);
        }
    }
    let any = try_port(0);
    let any = any.map_err(|e| CoreError::Network(format!("no free port on {ip}: {e}")))?;
    Ok(any.port())
}

/// The address the host itself (and the owner on the same machine) uses
/// to reach a socket bound to `bind`.
pub fn local_reach(bind: IpAddr) -> IpAddr {
    if bind.is_unspecified() {
        IpAddr::V4(Ipv4Addr::LOCALHOST)
    } else {
        bind
    }
}

/// Creates a community: keys, the founding entries, the host profile and
/// the owner's own member profile (which connects to the host like any
/// member).
pub fn create_community(data: &Path, setup: &HostSetup) -> Result<Created, CoreError> {
    let host_keys = NewKeys::generate()?;
    let owner_keys = NewKeys::generate()?;
    // Spike 17: the owner's recovery code. Its public half goes into the
    // community's very first entry.
    let code = crate::recovery::new_code()?;
    let server = endpoint_id(&host_keys.transport);
    let recovery = code.key_for(&server).public();
    let owner = SigningKey::from_seed(owner_keys.device);
    let server = SigningKey::from_seed(host_keys.device);
    let owner_name = match &setup.owner_name {
        Some(n) => Some(crate::people::check_display_name(n)?),
        None => None,
    };
    let founded = found_community(
        &owner,
        &server,
        &setup.name,
        owner_name.as_deref(),
        recovery,
        now_ms(),
    )
    .map_err(|e| CoreError::Rejected(format!("{e:?}")))?;
    let hex = founded.community.to_hex();
    let relay_port = match setup.relay_port {
        0 => free_port(setup.bind_ip, true)?,
        p => p,
    };
    let quic_port = match setup.quic_port {
        0 => free_port(setup.bind_ip, false)?,
        p => p,
    };
    let local = local_reach(setup.bind_ip);
    // Spike 8: the server signs statements with its device key.
    let statement_pub = server.public();
    let server_info = ServerInfo {
        endpoint: pooch_crypto::to_hex(&endpoint_id(&host_keys.transport)),
        relays: vec![format!("http://{}", SocketAddr::new(local, relay_port))],
        direct: vec![SocketAddr::new(local, quic_port).to_string()],
        statement_key: pooch_crypto::to_hex(&statement_pub.0),
    };
    let records: Vec<Vec<u8>> = founded.entries.iter().map(|e| e.bytes().to_vec()).collect();

    let host_dir = paths::host_dir(data, &hex);
    let host_cfg = ProfileConfig {
        version: VERSION,
        kind: ProfileKind::Host,
        community: hex.clone(),
        community_name: setup.name.clone(),
        identity: founded.server_identity.to_hex(),
        server: server_info.clone(),
        next_seq: founded.server_next_seq,
        stated: Default::default(),
        device_name: "community server".into(),
        host: Some(HostConfig {
            relay_port,
            quic_port,
            bind_ip: setup.bind_ip.to_string(),
            settings: setup.settings.clone(),
            backup_relay: setup.backup_relay.clone(),
            public_address: None,
            public_ports: None,
            port_mapping: setup.port_mapping,
            files: Default::default(),
            owner_code_saved: None,
            reachable_at: None,
            put_back: false,
        }),
        max_file: None,
        ended: None,
        turn_off_links: false,
        keep_files: None,
        device_names: Default::default(),
        removing: Vec::new(),
        recovery: None,
        server_said: false,
        earlier: Vec::new(),
        on_trial: None,
        trial_called: false,
        agent: None,
        // Posted, sealed, by the server once it has created #general's
        // group (it is the first committer), so a joiner has something to
        // read even if the owner's device is offline.
        pending_welcome: Some(format!("Welcome to {}!", setup.name)),
        last_connect_ms: None,
        appear_offline: false,
        pending_name: None,
    };
    drop(Profile::create(
        &host_dir, host_cfg, host_keys, &records, None,
    )?);

    let me_dir = paths::me_dir(data, &hex);
    let me_cfg = ProfileConfig {
        version: VERSION,
        kind: ProfileKind::Member,
        community: hex,
        community_name: setup.name.clone(),
        identity: founded.community.to_hex(),
        server: server_info,
        next_seq: founded.owner_next_seq,
        stated: Default::default(),
        device_name: setup.device_name.clone(),
        max_file: None,
        ended: None,
        turn_off_links: false,
        keep_files: None,
        device_names: Default::default(),
        removing: Vec::new(),
        recovery: None,
        server_said: false,
        earlier: Vec::new(),
        on_trial: None,
        trial_called: false,
        host: None,
        agent: None,
        pending_welcome: None,
        last_connect_ms: None,
        appear_offline: false,
        pending_name: None,
    };
    drop(Profile::create(
        &me_dir,
        me_cfg,
        owner_keys,
        &records,
        Some(&code),
    )?);
    Ok(Created {
        community: founded.community,
        host_dir,
        me_dir,
    })
}

/// The community name in a genesis entry.
pub fn community_name(genesis: &[u8]) -> String {
    SignedEntry::decode(genesis)
        .ok()
        .and_then(|g| match Body::decode(g.entry().kind, &g.entry().body) {
            Ok(Body::CommunityGenesis(b)) => Some(b.name),
            _ => None,
        })
        .unwrap_or_else(|| "community".into())
}

/// Server info from an invite's Iroh dial info, without the relays that
/// can't be called ([`crate::places::relays`]).
pub fn server_info_from(dial: &IrohDial, statement_key: &PublicKey) -> ServerInfo {
    ServerInfo {
        endpoint: pooch_crypto::to_hex(&dial.endpoint),
        relays: crate::places::relays(&dial.relays),
        direct: dial.direct.iter().map(|a| a.to_string()).collect(),
        statement_key: pooch_crypto::to_hex(&statement_key.0),
    }
}

/// The transport dial info for a server.
pub fn dial_info(s: &ServerInfo) -> Result<DialInfo, CoreError> {
    let peer = parse_hex32(&s.endpoint)
        .ok_or_else(|| CoreError::corrupt("profile.json", "server endpoint"))?;
    let direct = s
        .direct
        .iter()
        .filter_map(|a| a.parse::<SocketAddr>().ok())
        .collect();
    Ok(DialInfo {
        peer: PeerId(peer),
        addr: DialAddr {
            relay: relay_of(s),
            direct,
        }
        .encode(),
    })
}

/// The relay to use for a server: the first that can be called.
pub fn relay_of(s: &ServerInfo) -> Option<String> {
    crate::places::relays(&s.relays).into_iter().next()
}

/// The server's addresses that are given as numbers: direct ones, and its
/// relays'.
pub fn server_addrs(s: &ServerInfo) -> Vec<SocketAddr> {
    let relays = s.relays.iter().filter_map(|r| r.strip_prefix("http://"));
    let relays = relays.map(|r| r.trim_end_matches('/'));
    let direct = s.direct.iter().map(String::as_str);
    direct
        .chain(relays)
        .filter_map(|a| a.parse().ok())
        .collect()
}

/// The statement key in server info.
pub fn statement_key(s: &ServerInfo) -> Result<PublicKey, CoreError> {
    parse_hex32(&s.statement_key)
        .map(PublicKey)
        .ok_or_else(|| CoreError::corrupt("profile.json", "statement key"))
}

/// Creates a member or agent profile after a `Welcome`.
pub fn create_member_profile(
    dir: &Path,
    welcomed: &Welcomed,
    server: ServerInfo,
    keys: NewKeys,
    device_name: &str,
    agent: Option<AgentConfig>,
) -> Result<(Profile, CommunityStore), CoreError> {
    let community = pooch_crypto::hash_blake3(&welcomed.genesis);
    let cfg = ProfileConfig {
        version: VERSION,
        kind: if agent.is_some() {
            ProfileKind::Agent
        } else {
            ProfileKind::Member
        },
        community: community.to_hex(),
        community_name: community_name(&welcomed.genesis),
        identity: welcomed.identity.to_hex(),
        server,
        stated: Default::default(),
        // A joiner signed its identity_genesis with seq 1 and its key
        // package entry with seq 2.
        next_seq: match (&welcomed.identity_genesis, &welcomed.key_package) {
            (Some(_), Some(_)) => 3,
            (Some(_), None) => 2,
            _ => 1,
        },
        device_name: device_name.into(),
        max_file: None,
        ended: None,
        turn_off_links: false,
        keep_files: None,
        device_names: Default::default(),
        removing: Vec::new(),
        recovery: None,
        server_said: false,
        earlier: Vec::new(),
        on_trial: None,
        trial_called: false,
        host: None,
        agent,
        pending_welcome: None,
        last_connect_ms: None,
        appear_offline: false,
        pending_name: None,
    };
    let mut records = vec![welcomed.genesis.clone()];
    // Not insertable until their parents sync, but keep them: they are
    // ours.
    records.extend(welcomed.identity_genesis.iter().cloned());
    records.extend(welcomed.key_package.iter().cloned());
    let code = welcomed.recovery.as_ref();
    let (profile, store) = Profile::create(dir, cfg, keys, &records, code)?;
    if let Some(state) = &welcomed.group_state {
        crate::group::write_enrolled_state(&profile, state)?;
    }
    Ok((profile, store))
}

/// Every community directory under `data` with a member profile (`me`).
pub fn my_communities(data: &Path) -> Result<Vec<String>, CoreError> {
    Ok(paths::list_communities(data)?
        .into_iter()
        .filter(|hex| paths::me_dir(data, hex).join("profile.json").exists())
        .collect())
}

/// Picks the community: the one given (hex or name prefix), or the only
/// one there is.
pub fn pick_community(data: &Path, want: Option<&str>) -> Result<String, CoreError> {
    let all = paths::list_communities(data)?;
    if all.is_empty() {
        return Err(CoreError::NoProfile(data.to_path_buf()));
    }
    match want {
        Some(w) => {
            let mut hits = Vec::new();
            for hex in &all {
                if hex.starts_with(w) {
                    hits.push(hex.clone());
                    continue;
                }
                for dir in [paths::me_dir(data, hex), paths::host_dir(data, hex)] {
                    if let Ok(Some(b)) =
                        pooch_store::files::read_optional(&dir.join("profile.json"))
                        && let Ok(cfg) = serde_json::from_slice::<ProfileConfig>(&b)
                        && cfg.community_name == w
                    {
                        hits.push(hex.clone());
                        break;
                    }
                }
            }
            hits.dedup();
            match hits.len() {
                1 => Ok(hits.remove(0)),
                0 => Err(CoreError::NotFound(format!(
                    "You're not in a community called {w}."
                ))),
                _ => Err(CoreError::NotFound(format!(
                    "More than one community matches {w}; use more of its ID."
                ))),
            }
        }
        None if all.len() == 1 => Ok(all[0].clone()),
        None => Err(CoreError::NotFound(
            "You're in more than one community; say which with --community.".into(),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A server's port isn't one that the system hands to any program that
    /// connects somewhere: from 32768 on Linux, from 49152 on Windows and
    /// macOS.
    #[test]
    fn a_port_is_none_that_the_system_hands_out() {
        for tcp in [true, false] {
            for _ in 0..50 {
                let p = free_port(Ipv4Addr::LOCALHOST.into(), tcp).unwrap();
                assert!((20_000..32_768).contains(&p), "{p}");
            }
        }
    }
}
