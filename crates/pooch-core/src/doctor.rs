//! Gathering facts for `pooch doctor`; `pooch-doctor` turns them into
//! plain-language findings.
//!
//! What is checked, and how:
//!
//! - **data folder**: exists, and a test file can be written atomically;
//! - **keys**: present, and owner-only on Unix (`--fix` makes them so),
//!   also those of a join that hasn't ended;
//! - **stored entries**: every log is read and checked without changing
//!   it (a torn tail is reported; opening the profile repairs it);
//! - **files** (hosts, spike 9): how much of the storage they may take is
//!   used, read without opening the store;
//! - **server**: a TCP connection to the community relay named in the
//!   profile, the community's own server and nobody else;
//! - **router** (hosts): the same port-mapping request `pooch host` makes,
//!   to the local router only;
//! - **reachability from outside**: *not* tested, because that needs a
//!   server outside the LAN, which would be a third party. The report says
//!   so instead of guessing;
//! - **clock**: against timestamps other members wrote.

use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

use pooch_doctor::{
    CommunityFacts, Facts, KeyState, LogState, MappingFacts, ProfileFacts, ReachFacts, ServerCheck,
};
use pooch_store::files::{PrivacyCheck, check_private, make_private};
use pooch_store::paths::{self, DataDirSource};
use pooch_store::{FileLog, ProfileLock, StoreError};
use pooch_wire::SignedEntry;

use crate::entries::now_ms;
use crate::net::Session;
use crate::profile::{ProfileConfig, ProfileKind};
use crate::reach::{Ask, Case, LadderInput, Router, decide, lan_ipv4};

/// What to check.
#[derive(Clone, Debug)]
pub struct DoctorOptions {
    /// The data folder.
    pub data: PathBuf,
    /// How it was chosen.
    pub source: DataDirSource,
    /// Try to reach each community's server.
    pub check_server: bool,
    /// Ask the router for port mappings (hosts).
    pub port_mapping: bool,
    /// `--tunnel` was asked for.
    pub tunnel: bool,
    /// Fix what can be fixed (key file permissions).
    pub fix: bool,
    /// Make and show an invite link (owners and moderators, when the host
    /// answers).
    pub make_invite: bool,
}

fn key_state(path: &Path, fix: bool) -> KeyState {
    if !path.exists() {
        return KeyState::Missing;
    }
    match check_private(path) {
        Ok(PrivacyCheck::Private) => KeyState::Private,
        Ok(PrivacyCheck::Exposed(mode)) => {
            if fix && make_private(path).is_ok() && key_state(path, false) == KeyState::Private {
                return KeyState::Fixed(mode);
            }
            KeyState::Exposed(mode)
        }
        Ok(PrivacyCheck::NotChecked) => KeyState::NotChecked,
        Err(_) => KeyState::Missing,
    }
}

fn log_state(path: &Path) -> LogState {
    match FileLog::inspect(path) {
        Ok((records, None)) => LogState::Intact { records },
        Ok((records, Some(r))) => LogState::TornTail {
            records,
            dropped_bytes: r.dropped_bytes,
            reason: r.reason.into(),
        },
        Err(e) => LogState::Unreadable(e.to_string()),
    }
}

fn read_cfg(dir: &Path) -> Option<ProfileConfig> {
    let b = pooch_store::files::read_optional(&dir.join("profile.json")).ok()??;
    serde_json::from_slice(&b).ok()
}

fn probe_server(cfg: &ProfileConfig) -> ServerCheck {
    let Some(url) = cfg.server.relays.first() else {
        return ServerCheck::NoAnswer {
            tried: "no address saved".into(),
        };
    };
    let addr = url
        .strip_prefix("http://")
        .and_then(|h| h.trim_end_matches('/').parse::<SocketAddr>().ok());
    match addr {
        Some(a) if TcpStream::connect_timeout(&a, Duration::from_secs(2)).is_ok() => {
            ServerCheck::Answered
        }
        _ => ServerCheck::NoAnswer { tried: url.clone() },
    }
}

/// Newest timestamp among entries in a log not signed by `own_device`.
fn newest_from_others(log: &Path, own_device: Option<[u8; 32]>) -> Option<u64> {
    let records = read_records(log)?;
    records
        .iter()
        .filter_map(|r| SignedEntry::decode(r).ok())
        .filter(|e| own_device.is_none_or(|d| e.entry().device.0 != d))
        .map(|e| e.entry().ts)
        .max()
}

fn read_records(log: &Path) -> Option<Vec<Vec<u8>>> {
    // Opening repairs a torn tail, which doctor must not do while another
    // process may hold the profile; read a copy instead.
    let dir = tempfile_dir()?;
    let copy = dir.join("copy.log");
    std::fs::copy(log, &copy).ok()?;
    let opened = FileLog::open(&copy).ok()?;
    let records = opened.records;
    drop(opened.log);
    let _ = std::fs::remove_dir_all(&dir);
    Some(records)
}

fn tempfile_dir() -> Option<PathBuf> {
    let r = pooch_crypto::random_bytes::<8>().ok()?;
    let d = std::env::temp_dir().join(format!("pooch-doctor-{}", pooch_crypto::to_hex(&r)));
    std::fs::create_dir_all(&d).ok()?;
    Some(d)
}

fn profile_facts(
    label: String,
    dir: &Path,
    opts: &DoctorOptions,
    newest: &mut Option<u64>,
) -> (ProfileFacts, Option<ProfileConfig>) {
    let cfg = read_cfg(dir);
    let mut key_names = vec!["device.key", "transport.key"];
    if cfg.as_ref().is_some_and(|c| c.kind == ProfileKind::Host) {
        // (Hosts from before spike 8 still have the first one. Nothing
        // uses it any more, so it isn't missed.)
        for n in ["statement.key", "invites.cbor"] {
            if dir.join(n).exists() {
                key_names.push(n);
            }
        }
    }
    // A recovery code that waits to be saved (spike 17).
    for name in crate::recovery::SECRETS {
        if dir.join(name).exists() {
            key_names.push(name);
        }
    }
    let keys = key_names
        .iter()
        .map(|n| (n.to_string(), key_state(&dir.join(n), opts.fix)))
        .collect();
    let in_use = matches!(ProfileLock::acquire(dir), Err(StoreError::Locked(_)));
    let log_path = dir.join("entries.log");
    let log = log_state(&log_path);
    let own = std::fs::read(dir.join("device.key"))
        .ok()
        .and_then(|b| <[u8; 32]>::try_from(b.as_slice()).ok())
        .map(|seed| pooch_crypto::SigningKey::from_seed(seed).public().0);
    if let Some(n) = newest_from_others(&log_path, own) {
        *newest = Some(newest.map_or(n, |m: u64| m.max(n)));
    }
    let old = matches!(
        crate::profile::read_config(dir),
        Err(crate::CoreError::OldFormat(_))
    );
    let server = match &cfg {
        Some(c) if opts.check_server && !old && c.kind != ProfileKind::Host => probe_server(c),
        _ => ServerCheck::NotTried,
    };
    let host = cfg.as_ref().and_then(|c| c.host.as_ref());
    let put_back = host.is_some_and(|h| h.put_back);
    let files = host.map(|h| {
        (
            pooch_files::store::usage(&dir.join(crate::files::DIR)),
            h.files.max_total,
        )
    });
    (
        ProfileFacts {
            label,
            dir: dir.display().to_string(),
            old,
            config_ok: cfg.is_some(),
            keys,
            log,
            in_use,
            server,
            files,
            put_back,
        },
        cfg,
    )
}

/// The files of joins that haven't ended: the same secrets as a profile's,
/// a recovery code that waits among them (spike 17).
fn joining_facts(data: &Path, fix: bool) -> (String, Vec<(String, KeyState)>) {
    let files = crate::joining::kept(data);
    let name = |p: &Path| p.file_name().map(|n| n.to_string_lossy().into_owned());
    let keys = files
        .iter()
        .filter_map(|p| Some((name(p)?, key_state(p, fix))))
        // (Gone since: that join has just ended.)
        .filter(|(_, s)| *s != KeyState::Missing);
    let dir = crate::joining::folder(data).display().to_string();
    (dir, keys.collect())
}

/// Gathers everything.
pub async fn gather(opts: &DoctorOptions) -> Facts {
    let data = &opts.data;
    let exists = data.is_dir();
    let writable = exists && {
        let probe = data.join(".pooch-doctor-probe");
        let ok =
            pooch_store::files::write_atomic(&probe, b"ok", pooch_store::files::Privacy::Normal)
                .is_ok();
        let _ = std::fs::remove_file(&probe);
        ok
    };
    let mut facts = Facts {
        version: crate::VERSION.into(),
        data_dir: data.display().to_string(),
        data_dir_source: match opts.source {
            DataDirSource::Flag => "--data-dir".into(),
            DataDirSource::Env => paths::DATA_DIR_ENV.into(),
            DataDirSource::Os => "standard".into(),
        },
        data_dir_exists: exists,
        data_dir_writable: writable,
        communities: Vec::new(),
        joining: joining_facts(data, opts.fix),
        now_ms: now_ms(),
        newest_seen_ms: None,
        reach: None,
        mapping: None,
        ports: None,
        tunnel_requested: opts.tunnel,
        invite_link: None,
    };
    let mut newest = None;
    let mut host_cfg = None;
    let mut me_for_invite = None;
    for hex in paths::list_communities(data).unwrap_or_default() {
        let mut profiles = Vec::new();
        let mut name = hex[..8].to_string();
        let host_dir = paths::host_dir(data, &hex);
        if host_dir.exists() {
            let (p, cfg) = profile_facts("the host".into(), &host_dir, opts, &mut newest);
            if let Some(c) = cfg {
                name = c.community_name.clone();
                if !p.old {
                    host_cfg = Some(c);
                }
            }
            profiles.push(p);
        }
        let me_dir = paths::me_dir(data, &hex);
        if me_dir.exists() {
            let (p, cfg) = profile_facts("you".into(), &me_dir, opts, &mut newest);
            if let Some(c) = &cfg {
                name = c.community_name.clone();
            }
            if p.server == ServerCheck::Answered && !p.in_use {
                me_for_invite = Some(me_dir.clone());
            }
            profiles.push(p);
        }
        for agent in paths::list_agents(data, &hex).unwrap_or_default() {
            let dir = paths::agent_dir(data, &hex, &agent);
            let (p, _) = profile_facts(format!("agent {agent}"), &dir, opts, &mut newest);
            profiles.push(p);
        }
        facts.communities.push(CommunityFacts {
            name,
            id: hex,
            profiles,
        });
    }
    facts.newest_seen_ms = newest;

    if let Some(cfg) = host_cfg
        && let Some(h) = cfg.host
    {
        let server = crate::profile::parse_hex32(&cfg.server.endpoint).unwrap_or_default();
        let loopback = h
            .bind_ip
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback());
        let tried = opts.port_mapping && h.port_mapping && !loopback;
        let mapping = match lan_ipv4().filter(|_| tried) {
            // (The same as the server asks for. If that runs, nothing
            // changes for it, and the ports stay open.)
            Some(here) => Some(
                Router::ask(Ask {
                    here,
                    relay_port: h.relay_port,
                    quic_port: h.quic_port,
                    public_ports: h.public_ports,
                    name: crate::net::router_name(&server),
                    stand_in: None,
                })
                .answers(Duration::from_secs(6))
                .await,
            ),
            None => tried.then(Default::default),
        };
        let report = decide(
            &LadderInput {
                lan_ip: if loopback { None } else { lan_ipv4() },
                loopback_only: loopback,
                mapping: mapping.clone(),
                backup_relay: h.backup_relay.clone(),
                tunnel_requested: opts.tunnel,
                public_address: h.public_address,
            },
            h.relay_port,
            h.quic_port,
        );
        if !loopback {
            let (ufw, lines) =
                crate::firewall::here(h.relay_port, h.quic_port, report.router_silent());
            facts.ports = Some(pooch_doctor::Ports {
                tcp: h.relay_port,
                udp: h.quic_port,
                ufw,
                lines,
            });
        }
        facts.reach = Some(match report.case {
            Case::Loopback => ReachFacts::Loopback,
            Case::PublicIp(ip) => ReachFacts::PublicIp(ip.to_string()),
            Case::Entered(ip) => ReachFacts::Entered(ip.to_string()),
            Case::Mapped {
                external,
                relay_mapped,
            } => ReachFacts::Mapped {
                external: external.to_string(),
                relay_mapped,
            },
            Case::DoubleNat { router_external } => {
                ReachFacts::DoubleNat(router_external.to_string())
            }
            Case::BackupRelay(u) => ReachFacts::BackupRelay(u),
            Case::LanOnly(_) => ReachFacts::LanOnly,
        });
        facts.mapping = Some(MappingFacts {
            tried,
            protocols: mapping.as_ref().and_then(|m| m.protocols),
            udp: mapping.as_ref().and_then(|m| m.udp).map(|a| a.to_string()),
            tcp: mapping.as_ref().and_then(|m| m.tcp).map(|a| a.to_string()),
        });
    }

    if opts.make_invite
        && let Some(dir) = me_for_invite
        && let Ok(mut s) = Session::open(&dir, Duration::from_secs(10)).await
    {
        let role = s.core.store().membership().state().role(&s.core.identity());
        if role.is_some_and(|r| r >= pooch_wire::body::Role::Mod)
            && let Ok(link) = s
                .create_invite(
                    pooch_invite::DEFAULT_LIFETIME_SECS,
                    None,
                    Duration::from_secs(10),
                )
                .await
        {
            facts.invite_link = Some(link);
        }
        s.close().await;
    }
    facts
}
