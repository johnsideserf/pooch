//! A whole community on the deterministic in-memory network
//! (`pooch-transport-mem`), with real profiles on disk.
//!
//! The same sans-IO cores and the same join path as over Iroh (invite
//! link → challenge → proof → `member_add` → Welcome → backfill) run here
//! in lockstep: [`MemCommunity::step`] advances every node by one tick and
//! the network by one step. Used by the deterministic checkpoint test and
//! by `pooch-mcp`'s tests.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use pooch_auth::RecoveryCode;
use pooch_crypto::SigningKey;
use pooch_invite::{Invite, IrohDial, TransportDial};
use pooch_store::paths;
use pooch_transport::{Frame, PeerId, Transport, TransportEvent};
use pooch_transport_iroh::endpoint_id;
use pooch_transport_mem::{MemNetwork, MemTransport};
use pooch_wire::{EntryId, IdentityId};

use crate::error::CoreError;
use crate::host::HostCore;
use crate::joining::{Keep, link_scope};
use crate::member::{AuthState, Enroll, EnrollMode, MemberCore};
use crate::profile::{AgentConfig, NewKeys, Profile};
use crate::recovery::{Contact, Outlook, Recovery};
use crate::setup::{HostSetup, create_member_profile, dial_info, server_info_from, statement_key};
use crate::{Core, apply, step};

/// How long [`MemCommunity::run_until`] goes on at least. Apps wait up to
/// some seconds for each other before they change keys.
const LEAST_WAIT: std::time::Duration = std::time::Duration::from_secs(20);

/// One member or agent node.
pub struct MemNode {
    /// Its core.
    pub core: MemberCore,
    /// Its transport.
    pub net: MemTransport,
    /// Its profile directory.
    pub dir: PathBuf,
    online: bool,
}

/// Where the owner of a [`MemCommunity`] stands with their recovery code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OwnerCode {
    /// Saved: people can be invited.
    Saved,
    /// Waiting to be saved.
    Waiting,
}

/// A community: the host, members and agents, all in memory.
pub struct MemCommunity {
    /// The network.
    pub net: MemNetwork,
    /// The host.
    pub host: HostCore,
    host_net: MemTransport,
    /// See [`MemCommunity::frames_after_the_tick`].
    last_frame: Option<(PeerId, Vec<u8>)>,
    /// The host profile directory.
    pub host_dir: PathBuf,
    /// Members and agents by name. "owner" is the founder.
    pub nodes: BTreeMap<String, MemNode>,
    data: PathBuf,
    hex: String,
    cut: std::collections::BTreeSet<String>,
    dials: Vec<TransportDial>,
    owner_code: RecoveryCode,
}

impl std::fmt::Debug for MemCommunity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MemCommunity")
            .field("nodes", &self.nodes.keys().collect::<Vec<_>>())
            .finish_non_exhaustive()
    }
}

/// True if `a` holds every head of every log in `b`.
fn contains_heads_of(a: &pooch_log::CommunityStore, b: &pooch_log::CommunityStore) -> bool {
    let mut logs = vec![b.community()];
    for l in b.content_logs() {
        if l != pooch_log::LogRef::Membership {
            logs.push(l.id(b.community()));
        }
    }
    logs.iter().flat_map(|l| b.heads(l)).all(|h| a.contains(&h))
}

fn peer_of(profile: &Profile) -> PeerId {
    PeerId(endpoint_id(&profile.transport_secret))
}

impl MemCommunity {
    /// Creates a community called `name` under `data`, with the owner's
    /// member node signed in as "owner".
    pub fn new(data: &Path, name: &str, seed: u64) -> Result<MemCommunity, CoreError> {
        Self::with_settings(data, name, seed, crate::profile::Settings::default())
    }

    /// [`MemCommunity::new`] with other community settings (such as the
    /// history setting).
    pub fn with_settings(
        data: &Path,
        name: &str,
        seed: u64,
        settings: crate::profile::Settings,
    ) -> Result<MemCommunity, CoreError> {
        Self::made(data, name, seed, settings, OwnerCode::Saved)
    }

    /// [`MemCommunity::new`] whose owner may not have saved their recovery
    /// code (spike 17) yet; it is [`MemCommunity::owner_code`].
    pub fn with_owner_code(
        data: &Path,
        name: &str,
        seed: u64,
        owner: OwnerCode,
    ) -> Result<MemCommunity, CoreError> {
        Self::made(data, name, seed, crate::profile::Settings::default(), owner)
    }

    /// The owner's first recovery code.
    pub fn owner_code(&self) -> &RecoveryCode {
        &self.owner_code
    }

    /// Uses a recovery code (spike 17) with the data folder `data`, and
    /// opens what comes of it as `name`. `look` is asked before anything is
    /// signed, as a person is.
    pub fn recover(
        &mut self,
        name: &str,
        data: &Path,
        code: &RecoveryCode,
        look: impl FnOnce(&Outlook),
    ) -> Result<(), CoreError> {
        let r = Recovery::new(data, self.address()?, code)?;
        self.recover_with(name, r, look)
    }

    /// [`MemCommunity::recover`] with a recovery made by the caller.
    pub fn recover_with(
        &mut self,
        name: &str,
        mut r: Recovery,
        look: impl FnOnce(&Outlook),
    ) -> Result<(), CoreError> {
        let c = self.call(&r, r.ask()?)?;
        r.answered(c)?;
        look(&r.outlook()?);
        let c = r.hand_in(name)?;
        let c = self.call(&r, c)?;
        let dir = r.finish(c)?;
        self.reopen(name, &dir)
    }

    /// Opens the profile at `dir` as `name`, after something else had it.
    pub fn reopen(&mut self, name: &str, dir: &Path) -> Result<(), CoreError> {
        self.open_node(name, dir)?;
        self.repartition();
        self.run_until(400, |c| c.ready(name))
    }

    /// Where the server is, as on paper.
    pub fn address(&self) -> Result<crate::profile::ServerInfo, CoreError> {
        let Some(TransportDial::Iroh(d)) = self.dials.first() else {
            return Err(pooch_invite::InviteError::NoUsableTransport.into());
        };
        let info = server_info_from(d, &pooch_crypto::PublicKey([0; 32]));
        crate::recovery::read_address(&crate::recovery::address_text(&info))
    }

    /// One connection of a recovery.
    pub fn call(&mut self, r: &Recovery, mut c: Contact) -> Result<Contact, CoreError> {
        let local = PeerId(endpoint_id(&r.transport()));
        // The program that had this address before is closed.
        self.net.crash(local);
        self.net.restart(local);
        for _ in 0..5 {
            self.step_all()?;
        }
        let mut net = self.net.add_node(local);
        self.repartition_with(Some(local));
        for _ in 0..400 {
            step(&mut c, &mut net)?;
            self.step_all()?;
            if c.is_done() {
                break;
            }
        }
        drop(net);
        self.net.crash(local);
        self.net.restart(local);
        for _ in 0..5 {
            self.step_all()?;
        }
        Ok(c)
    }

    fn made(
        data: &Path,
        name: &str,
        seed: u64,
        settings: crate::profile::Settings,
        owner: OwnerCode,
    ) -> Result<MemCommunity, CoreError> {
        let created = crate::setup::create_community(
            data,
            &HostSetup {
                name: name.into(),
                settings,
                bind_ip: std::net::Ipv4Addr::LOCALHOST.into(),
                relay_port: 1,
                quic_port: 2,
                port_mapping: false,
                backup_relay: None,
                device_name: "owner's laptop".into(),
                owner_name: None,
            },
        )?;
        let owner_code = created.code_to_save()?;
        if owner == OwnerCode::Saved {
            let t = owner_code.text();
            created.code_saved(&[(0, t.group(0)), (1, t.group(1))])?;
        }
        let net = MemNetwork::new(seed);
        let (profile, store) = Profile::open(&created.host_dir)?;
        let local = peer_of(&profile);
        let host_net = net.add_node(local);
        let dials = vec![TransportDial::Iroh(IrohDial {
            endpoint: local.0,
            relays: vec!["http://127.0.0.1:1".into()],
            direct: vec!["127.0.0.1:2".parse().map_err(|_| CoreError::NoRandomness)?],
        })];
        let host = HostCore::new(profile, store, local, dials.clone())?;
        let mut c = MemCommunity {
            dials,
            net,
            host,
            host_net,
            last_frame: None,
            host_dir: created.host_dir,
            nodes: BTreeMap::new(),
            data: data.to_path_buf(),
            hex: created.community.to_hex(),
            cut: Default::default(),
            owner_code,
        };
        c.open_node("owner", &created.me_dir)?;
        c.run_until(400, |c| c.ready("owner"))?;
        Ok(c)
    }

    fn open_node(&mut self, name: &str, dir: &Path) -> Result<(), CoreError> {
        let (profile, store) = Profile::open(dir)?;
        let server = dial_info(&profile.config.server)?;
        let key = statement_key(&profile.config.server)?;
        let local = peer_of(&profile);
        let net = self.net.add_node(local);
        let core = MemberCore::new(profile, store, local, server, key, false)?;
        self.nodes.insert(
            name.into(),
            MemNode {
                core,
                net,
                dir: dir.to_path_buf(),
                online: true,
            },
        );
        Ok(())
    }

    /// Joins with an invite link as a person or, with `agent_of`, as an
    /// agent of that member. Fails like `pooch join` would.
    pub fn join(
        &mut self,
        name: &str,
        link: &str,
        agent_of: Option<IdentityId>,
    ) -> Result<(), CoreError> {
        self.join_while(name, link, agent_of, |_, _| {})
    }

    /// [`MemCommunity::join`], with a say in every step before the server
    /// has answered (to cut the joiner off halfway): `each` gets the
    /// community and the joiner's address on the network.
    pub fn join_while(
        &mut self,
        name: &str,
        link: &str,
        agent_of: Option<IdentityId>,
        mut each: impl FnMut(&mut MemCommunity, PeerId),
    ) -> Result<(), CoreError> {
        let invite = Invite::from_link(link)?;
        let dial = invite
            .iroh()
            .cloned()
            .ok_or(pooch_invite::InviteError::NoUsableTransport)?;
        let dir = match agent_of {
            None => paths::community_dir(&self.data, &self.hex).join(format!("member-{name}")),
            Some(_) => paths::agent_dir(&self.data, &self.hex, name),
        };
        let mut keys = NewKeys::generate()?;
        let agent = agent_of.map(|_| name);
        // The joiner's own computer.
        let home = self.data.join(format!("at-{name}"));
        let (keep, before) = Keep::open(&home, &invite, &dial.endpoint, agent, keys.device)?;
        keys.device = keep.device();
        let local = PeerId(endpoint_id(&keys.transport));
        let mut net = self.net.add_node(local);
        let mut provisional = server_info_from(&dial, &pooch_crypto::PublicKey([0; 32]));
        let server = dial_info(&provisional)?;
        let mut enroll = Enroll::new(
            EnrollMode::Join { invite, agent_of },
            SigningKey::from_seed(keys.device),
            local,
            server,
        )
        .within(link_scope(&provisional))
        .keeping(keep.clone(), before);
        for _ in 0..400 {
            step(&mut enroll, &mut net)?;
            self.step_all()?;
            if enroll.result().is_some() {
                break;
            }
            each(self, local);
        }
        let welcomed = enroll.into_result().inspect_err(|e| keep.failed(e))?;
        provisional.statement_key = pooch_crypto::to_hex(&welcomed.statement_key.0);
        let agent = agent_of.map(|o| AgentConfig {
            name: name.into(),
            owner: o.to_hex(),
        });
        drop(net);
        let (profile, store) =
            create_member_profile(&dir, &welcomed, provisional, keys, name, agent)?;
        drop((profile, store));
        keep.forget();
        self.net.crash(local);
        self.net.restart(local);
        self.open_node(name, &dir)?;
        self.run_until(400, |c| c.ready(name))
    }

    /// Links `name` as another device of the person at `of`: that one signs
    /// the `device_add`, then the new device signs in (spike 15).
    pub fn link_device(&mut self, name: &str, of: &str) -> Result<(), CoreError> {
        let keys = NewKeys::generate()?;
        let device = SigningKey::from_seed(keys.device).public();
        let id = self.node(of)?.core.add_device(device)?;
        self.run_until(400, |c| c.host.store().contains(&id))?;
        let identity = self.node(of)?.core.identity();
        self.sign_in_device(name, identity, keys)
    }

    /// Signs in with the device in `keys`, as `identity`. Fails like
    /// `pooch device link` would.
    pub fn sign_in_device(
        &mut self,
        name: &str,
        identity: IdentityId,
        keys: NewKeys,
    ) -> Result<(), CoreError> {
        let community = self.host.store().community();
        let local = PeerId(endpoint_id(&keys.transport));
        let info = self.node("owner")?.core.profile().config.server.clone();
        let mut net = self.net.add_node(local);
        let mut enroll = Enroll::new(
            EnrollMode::Device {
                identity,
                community,
            },
            SigningKey::from_seed(keys.device),
            local,
            dial_info(&info)?,
        );
        for _ in 0..400 {
            step(&mut enroll, &mut net)?;
            self.step_all()?;
            if enroll.result().is_some() {
                break;
            }
        }
        let welcomed = enroll.into_result()?;
        drop(net);
        let dir = paths::community_dir(&self.data, &self.hex).join(format!("member-{name}"));
        drop(create_member_profile(
            &dir, &welcomed, info, keys, name, None,
        )?);
        self.net.crash(local);
        self.net.restart(local);
        self.open_node(name, &dir)?;
        self.run_until(400, |c| c.ready(name))
    }

    /// Someone who was removed comes back with a new invite (spike 10).
    /// Fails like `pooch join` would.
    pub fn rejoin(&mut self, name: &str, link: &str) -> Result<(), CoreError> {
        self.node(name)?.core.rejoin(link)?;
        self.run_until(800, |c| {
            c.nodes
                .get(name)
                .is_some_and(|n| n.core.rejoin_result().is_some())
        })?;
        if let Some(Err(CoreError::Refused { code, message })) =
            self.node(name)?.core.rejoin_result()
        {
            return Err(CoreError::Refused {
                code: code.clone(),
                message: message.clone(),
            });
        }
        self.run_until(400, |c| c.ready(name))
    }

    /// The node called `name`.
    pub fn node(&mut self, name: &str) -> Result<&mut MemNode, CoreError> {
        self.nodes
            .get_mut(name)
            .ok_or_else(|| CoreError::NotFound(format!("no node {name}")))
    }

    /// A member's identity.
    pub fn identity(&self, name: &str) -> Option<IdentityId> {
        self.nodes.get(name).map(|n| n.core.identity())
    }

    /// Signed in, and holding everything the server announced.
    pub fn ready(&self, name: &str) -> bool {
        self.nodes
            .get(name)
            .is_some_and(|n| matches!(n.core.auth(), AuthState::Ready) && n.core.synced())
    }

    /// Takes a node offline (as a crash or lost network would).
    pub fn go_offline(&mut self, name: &str) -> Result<(), CoreError> {
        let n = self.node(name)?;
        n.online = false;
        let peer = n.net.local_peer();
        self.net.crash(peer);
        Ok(())
    }

    /// Brings a node back: it reopens its profile from disk, as a restarted
    /// program would, and reconnects.
    pub fn come_back(&mut self, name: &str) -> Result<(), CoreError> {
        let dir = self.node(name)?.dir.clone();
        let peer = self.node(name)?.net.local_peer();
        self.nodes.remove(name);
        self.net.restart(peer);
        self.open_node(name, &dir)
    }

    /// Cuts a node off the network while it keeps running (it sees the
    /// connection drop and keeps trying), as losing Wi-Fi would.
    pub fn cut(&mut self, name: &str) -> Result<(), CoreError> {
        self.node(name)?;
        self.cut.insert(name.to_string());
        self.repartition();
        Ok(())
    }

    /// Gives `to` an entry that `from` holds, past the network and without
    /// the server's word on when it came, as a peer other than the server
    /// could (spike 12). False if `from` doesn't have it.
    pub fn hand_over(&mut self, from: &str, to: &str, id: &EntryId) -> Result<bool, CoreError> {
        let entry = self.node(from)?.core.store().get(id);
        let Some(bytes) = entry.map(|e| e.bytes().to_vec()) else {
            return Ok(false);
        };
        self.node(to)?.core.receive_unanchored(&bytes);
        Ok(true)
    }

    /// Undoes [`MemCommunity::cut`]; the node reconnects by itself.
    pub fn reconnect(&mut self, name: &str) {
        self.cut.remove(name);
        self.repartition();
    }

    fn repartition(&mut self) {
        self.repartition_with(None);
    }

    /// `more` is somebody who isn't a node yet, and isn't cut off.
    fn repartition_with(&mut self, more: Option<PeerId>) {
        self.cut.retain(|n| self.nodes.contains_key(n));
        if self.cut.is_empty() {
            self.net.heal();
            return;
        }
        let mut main = vec![self.host_net.local_peer()];
        main.extend(more);
        let mut groups = Vec::new();
        for (name, n) in &self.nodes {
            if self.cut.contains(name) {
                groups.push(vec![n.net.local_peer()]);
            } else {
                main.push(n.net.local_peer());
            }
        }
        groups.push(main);
        self.net.partition(&groups);
    }

    /// True if the node is cut off.
    pub fn is_cut(&self, name: &str) -> bool {
        self.cut.contains(name)
    }

    /// Crashes a node and restarts it from its profile on disk (a killed
    /// and restarted program). Its cut, if any, stays.
    pub fn restart(&mut self, name: &str) -> Result<(), CoreError> {
        self.go_offline(name)?;
        self.come_back(name)?;
        self.repartition();
        Ok(())
    }

    /// Crashes the host and restarts it from its profile on disk.
    pub fn restart_host(&mut self) -> Result<(), CoreError> {
        let peer = self.host_net.local_peer();
        self.net.crash(peer);
        self.net.restart(peer);
        self.host.release_lock();
        let (profile, store) = Profile::open(&self.host_dir)?;
        self.host_net = self.net.add_node(peer);
        self.host = HostCore::new(profile, store, peer, self.dials.clone())?;
        self.repartition();
        Ok(())
    }

    /// Removes a node and hands over its core (e.g. to serve it over MCP
    /// without a network).
    pub fn take_core(&mut self, name: &str) -> Result<MemberCore, CoreError> {
        let n = self
            .nodes
            .remove(name)
            .ok_or_else(|| CoreError::NotFound(format!("no node {name}")))?;
        self.net.crash(n.net.local_peer());
        Ok(n.core)
    }

    fn step_all(&mut self) -> Result<(), CoreError> {
        if let Some((from, bytes)) = self.last_frame.clone() {
            self.host.on_tick();
            while let Some(ev) = self.host_net.poll_event() {
                self.host.handle(ev);
            }
            if let Ok(frame) = Frame::new(bytes) {
                self.host.handle(TransportEvent::Frame { from, frame });
            }
            self.host.room(&|p| self.host_net.room(p));
            let outs = self.host.drain()?;
            apply(outs, &mut self.host_net).map_err(|e| CoreError::Network(e.to_string()))?;
        } else {
            step(&mut self.host, &mut self.host_net)?;
        }
        for n in self.nodes.values_mut() {
            if n.online {
                step(&mut n.core, &mut n.net)?;
            }
        }
        self.net.advance();
        Ok(())
    }

    /// Lets the server handle what came in after its tick and before it
    /// looks at what to send, as it can happen in its real loop. The frame
    /// `last` comes after all others, each time.
    pub fn frames_after_the_tick(&mut self, last: Option<(PeerId, Vec<u8>)>) {
        self.last_frame = last;
    }

    /// One tick everywhere.
    pub fn step(&mut self) -> Result<(), CoreError> {
        self.step_all()
    }

    /// Steps until `done` holds; fails after `max` steps that took at least
    /// 20 s. (The clocks are real, and some steps take much less than a
    /// millisecond.)
    pub fn run_until(
        &mut self,
        max: u32,
        mut done: impl FnMut(&MemCommunity) -> bool,
    ) -> Result<(), CoreError> {
        let began = std::time::Instant::now();
        let mut steps = 0;
        while steps < max || began.elapsed() < LEAST_WAIT {
            steps += 1;
            if done(self) {
                return Ok(());
            }
            self.step_all()?;
        }
        if done(self) {
            Ok(())
        } else {
            Err(CoreError::Timeout("the in-memory community to settle"))
        }
    }

    /// Steps until every online node is synced, the host holds everything
    /// every online node has, and the host is idle. Nodes the server put
    /// out of the community don't count.
    pub fn settle(&mut self, max: u32) -> Result<(), CoreError> {
        self.run_until(max, |c| {
            let mut here = c
                .nodes
                .iter()
                .filter(|(_, n)| n.online && n.core.ended().is_none());
            c.host.node().is_idle()
                && here.all(|(name, n)| {
                    c.ready(name)
                        && contains_heads_of(c.host.store(), n.core.store())
                        && contains_heads_of(n.core.store(), c.host.store())
                })
        })
    }

    /// Steps until `name` can post to `log` (its keys for the log's group
    /// are current).
    pub fn wait_can_post(
        &mut self,
        name: &str,
        log: &pooch_wire::LogId,
        max: u32,
    ) -> Result<(), CoreError> {
        let name = name.to_string();
        let log = *log;
        self.run_until(max, move |c| {
            c.nodes
                .get(&name)
                .is_some_and(|n| n.core.can_post(&log).is_ok())
        })
    }

    /// Makes an invite on the host directly.
    pub fn invite(&mut self, max_uses: Option<u32>) -> Result<String, CoreError> {
        self.host
            .create_invite(pooch_invite::DEFAULT_LIFETIME_SECS, max_uses)
    }

    /// Feeds a core's outputs into its transport right away.
    pub fn flush(&mut self, name: &str) -> Result<(), CoreError> {
        let n = self.node(name)?;
        n.core.room(&|p| n.net.room(p));
        let outs = n.core.drain()?;
        crate::apply(outs, &mut n.net).map_err(|e| CoreError::Network(e.to_string()))
    }
}
