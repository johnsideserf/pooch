//! Running cores over real Iroh, with Tokio.
//!
//! - [`drive`] runs any [`Core`] on an [`IrohTransport`] until a condition
//!   holds, ticking every [`TICK`].
//! - [`Session`] is a signed-in member or agent profile, connected.
//! - [`join`] goes from an invite link to a connected [`Session`].
//! - [`start_host`] runs the community server and its relay in a task.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use pooch_crypto::SigningKey;
use pooch_invite::{Invite, InviteError, IrohDial, TransportDial, default_policy};
use pooch_store::paths;
use pooch_transport::{PeerId, Transport};
use pooch_transport_iroh::{
    CommunityRelay, IrohConfig, IrohError, IrohTransport, RelayRules, endpoint_id,
};
use pooch_wire::{EntryId, IdentityId};
use tokio::sync::{mpsc, oneshot, watch};

use crate::error::CoreError;
use crate::files::FileLimits;
use crate::host::{HostCore, HostEvent};
use crate::joining::{Keep, link_scope};
use crate::member::{AuthState, Enroll, EnrollMode, MemberCore, Welcomed};
use crate::profile::{AgentConfig, NewKeys, Profile, parse_hash};
use crate::reach::{Ask, Case, LadderInput, ReachReport, Router, StandIn, decide, lan_ipv4};
use crate::recovery::{Contact, Recovery};
use crate::relaying::RelayMembers;
use crate::setup::{
    create_member_profile, dial_info, local_reach, relay_of, server_info_from, statement_key,
};
use crate::{Core, apply};

/// One logical tick.
pub const TICK: Duration = Duration::from_millis(50);
/// How long to wait for the relay before trying direct paths anyway.
const ONLINE_WAIT: Duration = Duration::from_secs(5);
/// How long a server tries to get each of its ports. Its last run lets go
/// of them in the background; under load that was seen to take more than
/// three seconds.
const PORT_WAIT: Duration = Duration::from_secs(12);
/// How often a server looks whether its own address is still the same. It
/// asks the routing table and its router's last answer; nothing is sent.
/// (The router is asked once a minute: [`crate::reach`].)
const LOOK_EVERY: Duration = Duration::from_secs(5);

/// [`apply`], and a line on standard error about what couldn't be sent. The
/// connection goes on: the rest still works.
fn send<T: pooch_transport::Transport>(outs: Vec<crate::Out>, net: &mut T) {
    if let Err(e) = apply(outs, net) {
        eprintln!("pooch: {e}");
    }
}

/// Sends what `core` has to say now. It hears first how much room there is:
/// what takes many frames waits for it, and would be lost otherwise.
fn go_out<C: Core + ?Sized, T: pooch_transport::Transport>(
    core: &mut C,
    net: &mut T,
) -> Result<(), CoreError> {
    core.room(&|p| net.room(p));
    let outs = core.drain()?;
    send(outs, net);
    Ok(())
}

/// Runs `core` on `net` until `done` holds, or fails after `limit`.
/// Stops consuming events the moment `done` holds, so the rest stay
/// queued for whoever drives the transport next.
pub async fn drive<C: Core>(
    core: &mut C,
    net: &mut IrohTransport,
    limit: Duration,
    what: &'static str,
    mut done: impl FnMut(&C) -> bool,
) -> Result<(), CoreError> {
    let start = Instant::now();
    let mut next_tick = tokio::time::Instant::now();
    loop {
        go_out(core, net)?;
        if done(core) {
            return Ok(());
        }
        if start.elapsed() > limit {
            return Err(CoreError::Timeout(what));
        }
        tokio::select! {
            ev = net.next_event() => match ev {
                Some(ev) => core.handle(ev),
                None => return Err(CoreError::Network("the network connection closed".into())),
            },
            _ = tokio::time::sleep_until(next_tick) => {
                core.on_tick();
                next_tick += TICK;
            }
        }
        while !done(core) {
            match net.poll_event() {
                Some(ev) => core.handle(ev),
                None => break,
            }
        }
    }
}

/// Binds a member's endpoint with the community relay as its only relay.
pub async fn bind_member(
    secret: [u8; 32],
    relay: Option<String>,
) -> Result<IrohTransport, CoreError> {
    let net = IrohTransport::bind(IrohConfig::new(secret, relay))
        .await
        .map_err(|e| CoreError::Network(e.to_string()))?;
    let _ = tokio::time::timeout(ONLINE_WAIT, net.online()).await;
    Ok(net)
}

/// A connected, signed-in member or agent.
pub struct Session {
    /// The protocol state.
    pub core: MemberCore,
    net: IrohTransport,
    next_tick: tokio::time::Instant,
    offline: bool,
    /// An invite link was used by somebody who is in already: only the
    /// address in it counted ([`MemberCore::look_at`]).
    pub was_in: bool,
}

impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Session")
            .field("identity", &self.core.identity())
            .finish_non_exhaustive()
    }
}

impl Session {
    /// Opens a profile, connects to the server and signs in.
    pub async fn open(dir: &Path, limit: Duration) -> Result<Session, CoreError> {
        let mut s = Session::start(dir).await?;
        s.hurry();
        let _ = tokio::time::timeout(ONLINE_WAIT, s.net.online()).await;
        s.wait(limit, "the community to let you in", |c| {
            matches!(c.auth(), AuthState::Ready | AuthState::Refused { .. })
        })
        .await?;
        if let AuthState::Refused { code, message } = s.core.auth().clone() {
            return Err(CoreError::Refused { code, message });
        }
        Ok(s)
    }

    /// Opens a profile and starts connecting, without waiting: everything
    /// saved is readable at once, posts queue in the outbox, and the
    /// connection comes up (and comes back) by itself as [`Session::turn`]
    /// runs. What an app uses; commands use [`Session::open`].
    pub async fn start(dir: &Path) -> Result<Session, CoreError> {
        let (profile, store) = Profile::open(dir)?;
        let server = dial_info(&profile.config.server)?;
        let key = statement_key(&profile.config.server)?;
        // No wait for the relay here (unlike `bind_member`): an app opens
        // at once and works from saved data; the dial uses the relay as
        // soon as it's up.
        let net = IrohTransport::bind(IrohConfig::new(
            profile.transport_secret,
            relay_of(&profile.config.server),
        ))
        .await
        .map_err(|e| CoreError::Network(e.to_string()))?;
        let local = net.local_peer();
        let core = MemberCore::new(profile, store, local, server, key, false)?;
        Ok(Session::from_parts(core, net))
    }

    /// For a command that is over soon: the first call goes to the server's
    /// earlier addresses too ([`crate::places`]).
    pub fn hurry(&mut self) {
        self.core.call_everywhere();
    }

    /// Opens a profile without connecting, for as long as it is open:
    /// only what is saved, and nobody is contacted (spike 11).
    pub async fn start_offline(dir: &Path) -> Result<Session, CoreError> {
        let (profile, store) = Profile::open(dir)?;
        let server = dial_info(&profile.config.server)?;
        let key = statement_key(&profile.config.server)?;
        // Not even the relay: without one the endpoint has nobody to ask.
        let net = IrohTransport::bind(IrohConfig::new(profile.transport_secret, None))
            .await
            .map_err(|e| CoreError::Network(e.to_string()))?;
        let core = MemberCore::new(profile, store, net.local_peer(), server, key, false)?;
        let mut s = Session::from_parts(core, net);
        s.offline = true;
        Ok(s)
    }

    fn from_parts(core: MemberCore, net: IrohTransport) -> Session {
        Session {
            core,
            net,
            next_tick: tokio::time::Instant::now(),
            offline: false,
            was_in: false,
        }
    }

    /// Why coming back ([`MemberCore::rejoin`]) got no answer in time.
    pub fn not_let_in(&self) -> CoreError {
        if *self.core.auth() != AuthState::Offline {
            return CoreError::Timeout("the community to let you in");
        }
        CoreError::Unreachable {
            scope: link_scope(&self.core.profile().config.server),
            detail: "the server didn't answer".into(),
        }
    }

    /// Nobody answered at the address in `link`, nor at the known ones
    /// ([`MemberCore::look_at`]).
    pub fn not_there(&self, link: &str) -> CoreError {
        let of_link = Invite::from_link(link).ok();
        let of_link = of_link.as_ref().and_then(Invite::iroh);
        let at = of_link.map(|d| server_info_from(d, &pooch_crypto::PublicKey([0; 32])));
        CoreError::Unreachable {
            scope: link_scope(at.as_ref().unwrap_or(&self.core.profile().config.server)),
            detail: "no answer at the link's address or the known ones".into(),
        }
    }

    /// Works offline (`true`): drops the connection to the server and
    /// stops reconnecting, as if the network were gone; posts wait in the
    /// outbox. `false` reconnects. (The app's "work offline" switch, and
    /// how tests take a member offline.)
    pub fn set_offline(&mut self, offline: bool) {
        if offline == self.offline {
            return;
        }
        self.offline = offline;
        if offline {
            let server = self.core.server_peer();
            self.net.disconnect(&server);
            while self.net.poll_event().is_some() {}
            self.core.handle(pooch_transport::TransportEvent::PeerGone {
                peer: server,
                reason: pooch_transport::GoneReason::Closed,
            });
        }
    }

    /// True while working offline.
    pub fn is_offline(&self) -> bool {
        self.offline
    }

    /// Dials now if not connected, giving up a dial that is under way: it
    /// began when the server wasn't up yet, and may take its 10 s to fail.
    /// For when the server has just come up on this computer, or the
    /// network has come back.
    pub fn redial(&mut self) {
        if self.offline || *self.core.auth() != AuthState::Offline {
            return;
        }
        self.net.disconnect(&self.core.server_peer());
        self.core.dial_soon();
    }

    /// Whether the system knows a way to the server or out of this
    /// computer at all (see [`crate::reach::has_route`]).
    pub fn has_route(&self) -> bool {
        crate::reach::has_route(&self.core.profile().config.all_addrs())
    }

    /// Waits for the next network event or tick, handles it and sends
    /// what results. Cancel-safe: an app runs it in a `select!` loop with
    /// its own commands.
    pub async fn turn(&mut self) -> Result<(), CoreError> {
        if self.offline {
            tokio::time::sleep_until(self.next_tick).await;
            while self.net.poll_event().is_some() {}
            self.core.on_tick();
            self.next_tick += TICK;
            // Everything stays local: no frames, no dialling.
            let _ = self.core.drain()?;
            return Ok(());
        }
        tokio::select! {
            ev = self.net.next_event() => match ev {
                Some(ev) => self.core.handle(ev),
                None => return Err(CoreError::Network("the network connection closed".into())),
            },
            _ = tokio::time::sleep_until(self.next_tick) => {
                self.core.on_tick();
                self.next_tick += TICK;
            }
        }
        while let Some(ev) = self.net.poll_event() {
            self.core.handle(ev);
        }
        self.flush()
    }

    /// Sends what the core has to send now (after a command changed it).
    pub fn flush(&mut self) -> Result<(), CoreError> {
        self.core.room(&|p| self.net.room(p));
        let outs = self.core.drain()?;
        if !self.offline {
            send(outs, &mut self.net);
            // The server has moved, and said so.
            if let Some(r) = relay_of(&self.core.profile().config.server) {
                self.net.use_relay(&r);
            }
        }
        Ok(())
    }

    /// Drives until `done` holds.
    pub async fn wait(
        &mut self,
        limit: Duration,
        what: &'static str,
        done: impl FnMut(&MemberCore) -> bool,
    ) -> Result<(), CoreError> {
        drive(&mut self.core, &mut self.net, limit, what, done).await
    }

    /// Waits until we have everything the server announced.
    pub async fn wait_synced(&mut self, limit: Duration) -> Result<(), CoreError> {
        self.wait(limit, "the community to catch you up", |c| {
            c.synced() || matches!(c.auth(), AuthState::Refused { .. })
        })
        .await?;
        if let AuthState::Refused { code, message } = self.core.auth().clone() {
            return Err(CoreError::Refused { code, message });
        }
        Ok(())
    }

    /// Waits until we can post to `log`: our keys for its group are
    /// current (spike 4). Posts through the outbox don't need this (they
    /// wait there); the immediate `say`/`open_task` paths do.
    pub async fn wait_can_post(
        &mut self,
        log: pooch_wire::LogId,
        limit: Duration,
    ) -> Result<(), CoreError> {
        match self
            .wait(limit, "your encryption keys", move |c| {
                c.can_post(&log).is_ok()
            })
            .await
        {
            Err(CoreError::Timeout(_)) => self.core.can_post(&log),
            other => other,
        }
    }

    /// Waits until the server acknowledged `id`.
    pub async fn wait_acked(&mut self, id: EntryId, limit: Duration) -> Result<(), CoreError> {
        self.wait(limit, "the community to confirm", move |c| c.acked(&id))
            .await
    }

    /// Runs for a while (keeps the connection serviced).
    pub async fn run_for(&mut self, d: Duration) -> Result<(), CoreError> {
        let until = Instant::now() + d;
        match self
            .wait(d + Duration::from_secs(1), "nothing", |_| {
                Instant::now() >= until
            })
            .await
        {
            Ok(()) | Err(CoreError::Timeout(_)) => Ok(()),
            Err(e) => Err(e),
        }
    }

    /// Services the connection without blocking: handles waiting events,
    /// ticks if a tick is due, sends output.
    pub fn pump(&mut self) -> Result<(), CoreError> {
        while let Some(ev) = self.net.poll_event() {
            self.core.handle(ev);
        }
        let now = tokio::time::Instant::now();
        while self.next_tick <= now {
            self.core.on_tick();
            self.next_tick += TICK;
        }
        go_out(&mut self.core, &mut self.net)
    }

    /// Asks the server for an invite link.
    pub async fn create_invite(
        &mut self,
        lifetime_secs: u64,
        max_uses: Option<u32>,
        limit: Duration,
    ) -> Result<String, CoreError> {
        self.core.request_invite(lifetime_secs, max_uses);
        self.wait(limit, "the community to make an invite", |c| {
            c.invite_result().is_some()
        })
        .await?;
        match self.core.invite_result() {
            Some(Ok(link)) => Ok(link.clone()),
            Some(Err(CoreError::Refused { code, message })) => Err(CoreError::Refused {
                code: code.clone(),
                message: message.clone(),
            }),
            _ => Err(CoreError::Timeout("the community to make an invite")),
        }
    }

    /// Simulates going offline: drops the connection without telling the
    /// server, as a crash or a lost network would.
    pub async fn close(self) {
        self.net.shutdown().await;
    }
}

/// Who is joining.
#[derive(Clone, Debug)]
pub enum JoinAs {
    /// A person, as this machine's member profile.
    Person {
        /// A name for this device.
        device_name: String,
    },
    /// An agent run by `owner` (the person's identity in the community).
    Agent {
        /// The agent's name.
        name: String,
        /// The owner's identity.
        owner: IdentityId,
    },
}

/// Runs an [`Enroll`] until the server has answered, for up to `limit`.
/// It dials again whenever a try fails; only a refusal ends it sooner.
async fn first_contact(
    mut enroll: Enroll,
    net: &mut IrohTransport,
    limit: Duration,
) -> Result<Welcomed, CoreError> {
    let done = |e: &Enroll| e.result().is_some();
    match drive(&mut enroll, net, limit, "the community to answer", done).await {
        // It knows how far it got.
        Ok(()) | Err(CoreError::Timeout(_)) => enroll.into_result(),
        Err(e) => Err(e),
    }
}

/// From an invite link to a connected session. Fails in plain language
/// for expired, used, forged or damaged links.
///
/// Until `limit` is over it keeps trying to reach the server. After a
/// failure there is no profile, and the same link still works, also one
/// that works once (see [`crate::joining`]).
pub async fn join(
    data: &Path,
    link: &str,
    who: JoinAs,
    limit: Duration,
) -> Result<Session, CoreError> {
    let invite = Invite::from_link(link)?;
    let dial: IrohDial = invite
        .iroh()
        .cloned()
        .ok_or(InviteError::NoUsableTransport)?;
    let hex = invite.community.to_hex();
    let (dir, agent_of, agent_cfg, device_name) = match &who {
        JoinAs::Person { device_name } => {
            (paths::me_dir(data, &hex), None, None, device_name.clone())
        }
        JoinAs::Agent { name, owner } => (
            paths::agent_dir(data, &hex, name),
            Some(*owner),
            Some(AgentConfig {
                name: name.clone(),
                owner: owner.to_hex(),
            }),
            format!("agent {name}"),
        ),
    };
    let mut keys = NewKeys::generate()?;
    let agent = agent_cfg.as_ref().map(|a| a.name.as_str());
    let (keep, before) = Keep::open(data, &invite, &dial.endpoint, agent, keys.device)?;
    if dir.join("profile.json").exists() {
        keep.forget();
        return come_back(dir, link, matches!(who, JoinAs::Agent { .. }), limit).await;
    }
    keys.device = keep.device();
    let start = Instant::now();
    let mut provisional = server_info_from(&dial, &pooch_crypto::PublicKey([0; 32]));
    let mut net = bind_member(keys.transport, relay_of(&provisional)).await?;
    let local = net.local_peer();
    let server = dial_info(&provisional)?;
    let enroll = Enroll::new(
        EnrollMode::Join { invite, agent_of },
        SigningKey::from_seed(keys.device),
        local,
        server.clone(),
    )
    .within(link_scope(&provisional))
    .keeping(keep.clone(), before);
    let left = limit.saturating_sub(start.elapsed());
    let welcomed = match first_contact(enroll, &mut net, left).await {
        Ok(w) => w,
        Err(e) => {
            keep.failed(&e);
            net.shutdown().await;
            return Err(e);
        }
    };
    provisional.statement_key = pooch_crypto::to_hex(&welcomed.statement_key.0);
    let (profile, store) =
        create_member_profile(&dir, &welcomed, provisional, keys, &device_name, agent_cfg)?;
    keep.forget();
    let core = MemberCore::new(profile, store, local, server, welcomed.statement_key, true)?;
    Ok(Session::from_parts(core, net))
}

/// The community an invite link is for.
pub fn community_of_link(link: &str) -> Result<pooch_wire::CommunityId, CoreError> {
    Ok(Invite::from_link(link)?.community)
}

/// An invite for a community this machine is in already. Somebody who was
/// removed from it comes back as the same person (spike 10). For anybody
/// else only the address in it counts: the host may have a new one
/// ([`MemberCore::look_at`]).
async fn come_back(
    dir: PathBuf,
    link: &str,
    agent: bool,
    limit: Duration,
) -> Result<Session, CoreError> {
    let mut s = match Session::start(&dir).await {
        // Open in another program: that one is in, or says it isn't.
        Err(CoreError::Store(pooch_store::StoreError::Locked(_))) if agent => {
            return Err(CoreError::Cannot(
                "You have an agent with this name here already, and it is running.".into(),
                "For another agent, choose another name. If the host has a new address, stop the program that runs this agent, and then do this again.",
            ));
        }
        Err(CoreError::Store(pooch_store::StoreError::Locked(_))) => {
            return Err(CoreError::Cannot(
                "You're already in this community, and Pooch is open on this computer.".into(),
                "If the host has a new address, paste the link in the open Pooch: + and then \"Join with a link\".",
            ));
        }
        other => other?,
    };
    if s.core.ended().is_none() {
        s.core.look_at(link)?;
        let answered = s
            .wait(limit, "the community to answer", |c| {
                matches!(c.auth(), AuthState::Ready | AuthState::Refused { .. })
            })
            .await;
        match (answered, s.core.auth().clone()) {
            (_, AuthState::Ready) => {
                s.was_in = true;
                return Ok(s);
            }
            // Put out while we were away: then the invite counts.
            _ if s.core.ended().is_some() => {}
            (_, AuthState::Refused { code, message }) => {
                return Err(CoreError::Refused { code, message });
            }
            (Err(CoreError::Timeout(_)), _) => return Err(s.not_there(link)),
            (Err(e), _) => return Err(e),
            (Ok(()), _) => return Err(s.not_let_in()),
        }
    }
    s.core.rejoin(link)?;
    match s
        .wait(limit, "the community to let you in", |c| {
            c.rejoin_result().is_some()
        })
        .await
    {
        Err(CoreError::Timeout(_)) => return Err(s.not_let_in()),
        other => other?,
    }
    match s.core.rejoin_result() {
        Some(Err(CoreError::Refused { code, message })) => Err(CoreError::Refused {
            code: code.clone(),
            message: message.clone(),
        }),
        _ => Ok(s),
    }
}

/// Signs in a device that was just added to an identity (by the old
/// device's `device_add`) and creates its profile.
pub async fn enroll_device(
    dir: &Path,
    server: crate::profile::ServerInfo,
    identity: IdentityId,
    community: pooch_wire::CommunityId,
    keys: NewKeys,
    device_name: &str,
    limit: Duration,
) -> Result<Session, CoreError> {
    let mut net = bind_member(keys.transport, relay_of(&server)).await?;
    let local = net.local_peer();
    let dial = dial_info(&server)?;
    let enroll = Enroll::new(
        EnrollMode::Device {
            identity,
            community,
        },
        SigningKey::from_seed(keys.device),
        local,
        dial.clone(),
    )
    .within(link_scope(&server));
    let welcomed = first_contact(enroll, &mut net, limit).await?;
    let (profile, store) = create_member_profile(dir, &welcomed, server, keys, device_name, None)?;
    let core = MemberCore::new(profile, store, local, dial, welcomed.statement_key, true)?;
    Ok(Session::from_parts(core, net))
}

/// What [`recover_begin`] found.
#[derive(Debug)]
pub enum Begun {
    /// The code is good: look at [`Recovery::outlook`], then
    /// [`recover_finish`].
    Ready(Box<Recovery>),
    /// An earlier try on this device had worked, but the answer got lost.
    Done(Box<Session>),
}

/// Proves a recovery code to the community at `server` and gets what is
/// needed to see what using it would change (spike 17). Changes nothing,
/// unless a recovery went out from here before and nobody here knows what
/// became of it: then that one is brought to its end instead. `text` is
/// what `server` was read from: if it is an invite link, it lets somebody
/// who was removed back in.
pub async fn recover_begin(
    data: &Path,
    server: crate::profile::ServerInfo,
    text: &str,
    code: &pooch_auth::RecoveryCode,
    limit: Duration,
) -> Result<Begun, CoreError> {
    let mut r = Recovery::new(data, server.clone(), code)?.invited(text);
    if let Some(dir) = r.unfinished() {
        if let Some(c) = r.again()? {
            let c = call(&r, c, limit).await?;
            let s = open_recovered(&r.finish(c)?, limit).await?;
            return Ok(Begun::Done(Box::new(s)));
        }
        // It was another code. This device's log says what became of that,
        // if it still gets it. Opening it needs the lock.
        drop(r);
        match open_recovered(&dir, limit).await {
            Ok(s) => s.close().await,
            Err(CoreError::Refused { .. }) => {}
            Err(e) => return Err(e),
        }
        r = Recovery::new(data, server, code)?.invited(text);
    }
    let c = call(&r, r.ask()?, limit).await?;
    r.answered(c)?;
    Ok(Begun::Ready(Box::new(r)))
}

/// Uses the code: signs the recovery, hands it in and signs in as an
/// ordinary device.
pub async fn recover_finish(
    mut r: Recovery,
    device_name: &str,
    limit: Duration,
) -> Result<Session, CoreError> {
    let c = r.hand_in(device_name)?;
    let c = call(&r, c, limit).await?;
    open_recovered(&r.finish(c)?, limit).await
}

/// Signs in as the new device and catches up: the next code can be shown
/// once this device's log has the recovery.
async fn open_recovered(dir: &Path, limit: Duration) -> Result<Session, CoreError> {
    let mut s = Session::open(dir, limit).await?;
    // It worked, whether or not the rest comes in now.
    let _ = s.wait_synced(limit).await;
    s.core.recovery_open()?;
    Ok(s)
}

/// One step of a recovery, until it has an answer or gives up. It dials
/// again when it has to, and the clock starts again whenever the answer got
/// further than before.
async fn call(r: &Recovery, mut c: Contact, limit: Duration) -> Result<Contact, CoreError> {
    let mut net = bind_member(r.transport(), relay_of(r.server())).await?;
    let what = "the community to answer";
    let ended = loop {
        let so_far = c.progress();
        let further = |c: &Contact| c.is_done() || c.progress() > so_far;
        match drive(&mut c, &mut net, limit, what, further).await {
            Ok(()) if c.is_done() => break Ok(()),
            Ok(()) => {}
            Err(e) => break Err(e),
        }
    };
    net.shutdown().await;
    match ended {
        Ok(()) | Err(CoreError::Timeout(_)) => Ok(c),
        Err(e) => Err(e),
    }
}

/// How to start a host.
#[derive(Clone, Debug, Default)]
pub struct HostStart {
    /// Overrides the stored port-mapping choice (`Some(false)` in tests).
    pub port_mapping: Option<bool>,
    /// `--tunnel` was asked for.
    pub tunnel_requested: bool,
    /// How long to wait for the router.
    pub mapping_wait: Option<Duration>,
    /// This computer's address on its network, for tests that change it;
    /// otherwise the system is asked.
    pub lan: Option<watch::Receiver<Ipv4Addr>>,
    /// The router to ask, for tests; otherwise the one that is there.
    pub router: Option<StandIn>,
    /// Keeps this public address for the community from now on
    /// (`Some(None)`: none).
    pub public_address: Option<Option<Ipv4Addr>>,
}

/// Where this server is, looked at again and again: a home's address
/// changes, and so does a laptop's.
struct Whereabouts {
    relay_port: u16,
    quic_port: u16,
    loopback_only: bool,
    ask_router: bool,
    router: Option<Router>,
    stand_in: Option<StandIn>,
    public_ports: Option<(u16, u16)>,
    /// How the router lists our ports ([`router_name`]).
    name: String,
    backup_relay: Option<String>,
    tunnel_requested: bool,
    public_address: Option<Ipv4Addr>,
    lan: Option<watch::Receiver<Ipv4Addr>>,
    lan_ip: Option<Ipv4Addr>,
}

impl Whereabouts {
    fn look(&mut self) -> ReachReport {
        let lan = match &self.lan {
            _ if self.loopback_only => None,
            Some(w) => Some(*w.borrow()),
            None => lan_ipv4(),
        };
        // Without a network it is as good as where it was: telling nobody is
        // better than telling them nothing.
        if lan.is_some() && lan != self.lan_ip {
            self.lan_ip = lan;
            // Another network, perhaps: what the last router agreed to is
            // about the old address.
            self.router = lan.filter(|_| self.ask_router).map(|here| {
                Router::ask(Ask {
                    here,
                    relay_port: self.relay_port,
                    quic_port: self.quic_port,
                    public_ports: self.public_ports,
                    name: self.name.clone(),
                    stand_in: self.stand_in.clone(),
                })
            });
        }
        let mapping = self.router.as_mut().map(Router::now);
        // (Without a network there is no router to ask, and it was tried.)
        let mapping = mapping.or_else(|| self.ask_router.then(Default::default));
        decide(
            &LadderInput {
                lan_ip: self.lan_ip,
                loopback_only: self.loopback_only,
                mapping,
                backup_relay: self.backup_relay.clone(),
                tunnel_requested: self.tunnel_requested,
                public_address: self.public_address,
            },
            self.relay_port,
            self.quic_port,
        )
    }
}

/// How the router lists the ports of this server, for the person who looks
/// there, and to tell our entries from those of another Pooch at home.
pub(crate) fn router_name(server: &[u8; 32]) -> String {
    let [a, b, c, ..] = server;
    format!("Pooch {a:02x}{b:02x}{c:02x}")
}

/// The public ports in `reach` that the router opened for us.
fn public_ports(reach: &ReachReport) -> Option<(u16, u16)> {
    let m = reach.mapping.as_ref()?;
    Some((m.tcp?.port(), m.udp?.port()))
}

/// The addresses in `reach`, as invite links hold them.
fn dial_of(endpoint: PeerId, reach: &ReachReport, local_ip: IpAddr, ports: (u16, u16)) -> IrohDial {
    let mut relays = reach.invite_relays.clone();
    let mut direct = reach.invite_direct.clone();
    if relays.is_empty() {
        relays.push(format!("http://{}", SocketAddr::new(local_ip, ports.0)));
    }
    if direct.is_empty() {
        direct.push(SocketAddr::new(local_ip, ports.1));
    }
    relays.truncate(crate::places::MOST_RELAYS);
    direct.truncate(crate::places::MOST_DIRECT);
    IrohDial {
        endpoint: endpoint.0,
        relays,
        direct,
    }
}

/// A request to a running host.
#[derive(Debug)]
pub enum HostCmd {
    /// Make an invite link.
    CreateInvite {
        /// Lifetime.
        lifetime_secs: u64,
        /// Uses.
        max_uses: Option<u32>,
        /// Where to answer.
        reply: oneshot::Sender<Result<String, CoreError>>,
    },
    /// Withdraw every open invite.
    RevokeInvites {
        /// Where to answer.
        reply: oneshot::Sender<Result<usize, CoreError>>,
    },
    /// Entry count and connected identities.
    Status {
        /// Where to answer.
        reply: oneshot::Sender<HostStatus>,
    },
    /// Change the limits on files (spike 9).
    SetFileLimits {
        /// The new limits.
        limits: FileLimits,
        /// Where to answer.
        reply: oneshot::Sender<Result<(), CoreError>>,
    },
    /// Change the public address the host entered.
    SetPublicAddress {
        /// The new one, or none.
        ip: Option<Ipv4Addr>,
        /// Where to answer, once it counts.
        reply: oneshot::Sender<Result<(), CoreError>>,
    },
}

/// A running host's state.
#[derive(Clone, Debug)]
pub struct HostStatus {
    /// Entries stored.
    pub entries: usize,
    /// Connected identities.
    pub connected: Vec<IdentityId>,
    /// Open invites.
    pub open_invites: usize,
    /// The limits on files (spike 9).
    pub file_limits: FileLimits,
    /// Bytes set aside for files.
    pub files_used: u64,
}

/// A host running in the background.
#[derive(Debug)]
pub struct RunningHost {
    /// The first invite link, made at start. Empty if there is none yet
    /// because the owner hasn't saved their recovery code
    /// ([`RunningHost::needs_code`]).
    pub link: String,
    /// There are no invite links before the owner has saved their recovery
    /// code (spike 17). [`HostEvent::OwnerCodeSaved`] says when.
    pub needs_code: bool,
    /// What the ladder found, and finds from now on.
    pub reach: watch::Receiver<ReachReport>,
    /// The relay URL the host itself uses.
    pub relay_url: String,
    /// The host profile directory.
    pub dir: PathBuf,
    /// Requests.
    pub cmd: mpsc::Sender<HostCmd>,
    /// Console events.
    pub events: mpsc::UnboundedReceiver<HostEvent>,
    stop: Option<oneshot::Sender<()>>,
    task: tokio::task::JoinHandle<Result<(), CoreError>>,
}

impl RunningHost {
    /// Makes an invite link.
    pub async fn create_invite(
        &self,
        lifetime_secs: u64,
        max_uses: Option<u32>,
    ) -> Result<String, CoreError> {
        let (tx, rx) = oneshot::channel();
        self.cmd
            .send(HostCmd::CreateInvite {
                lifetime_secs,
                max_uses,
                reply: tx,
            })
            .await
            .map_err(|_| CoreError::Network("the host stopped".into()))?;
        rx.await
            .map_err(|_| CoreError::Network("the host stopped".into()))?
    }

    /// Asks for the host's state.
    pub async fn status(&self) -> Result<HostStatus, CoreError> {
        let (tx, rx) = oneshot::channel();
        self.cmd
            .send(HostCmd::Status { reply: tx })
            .await
            .map_err(|_| CoreError::Network("the host stopped".into()))?;
        rx.await
            .map_err(|_| CoreError::Network("the host stopped".into()))
    }

    /// Changes the limits on files (spike 9). Files already stored stay.
    pub async fn set_file_limits(&self, limits: FileLimits) -> Result<(), CoreError> {
        let (tx, rx) = oneshot::channel();
        self.cmd
            .send(HostCmd::SetFileLimits { limits, reply: tx })
            .await
            .map_err(|_| CoreError::Network("the host stopped".into()))?;
        rx.await
            .map_err(|_| CoreError::Network("the host stopped".into()))?
    }

    /// Changes the public address that links name and members are told, for
    /// a host who opened both ports in the router by hand. Kept for the next
    /// start. Check it with [`crate::reach::public_address`] first.
    pub async fn set_public_address(&self, ip: Option<Ipv4Addr>) -> Result<(), CoreError> {
        let (tx, rx) = oneshot::channel();
        self.cmd
            .send(HostCmd::SetPublicAddress { ip, reply: tx })
            .await
            .map_err(|_| CoreError::Network("the host stopped".into()))?;
        rx.await
            .map_err(|_| CoreError::Network("the host stopped".into()))?
    }

    /// Stops the host and waits for it to finish.
    pub async fn stop(mut self) -> Result<(), CoreError> {
        if let Some(s) = self.stop.take() {
            let _ = s.send(());
        }
        self.task
            .await
            .map_err(|e| CoreError::Network(e.to_string()))?
    }

    /// Waits until the host stops by itself (an error).
    pub async fn wait(self) -> Result<(), CoreError> {
        self.task
            .await
            .map_err(|e| CoreError::Network(e.to_string()))?
    }
}

/// Opens a host profile, runs the reachability ladder, starts the relay
/// and the server, makes the first invite link, and keeps serving in a
/// background task.
pub async fn start_host(dir: &Path, opts: HostStart) -> Result<RunningHost, CoreError> {
    let (mut profile, store) = Profile::open(dir)?;
    if let (Some(ip), Some(h)) = (opts.public_address, profile.config.host.as_mut()) {
        h.public_address = ip;
        profile.save_config()?;
    }
    let host = profile
        .config
        .host
        .clone()
        .ok_or_else(|| CoreError::corrupt("profile.json", "not a host profile"))?;
    if host.settings.mode == "private" {
        return Err(CoreError::NotYet(
            "Private mode is coming later. For now, communities are Direct.",
        ));
    }
    let bind_ip: IpAddr = host
        .bind_ip
        .parse()
        .map_err(|_| CoreError::corrupt("profile.json", "bind_ip"))?;
    let local_ip = local_reach(bind_ip);
    let loopback_only = bind_ip.is_loopback();

    // Ladder step 1: the router.
    let ask_router = opts.port_mapping.unwrap_or(host.port_mapping) && !loopback_only;
    let mut at = Whereabouts {
        relay_port: host.relay_port,
        quic_port: host.quic_port,
        loopback_only,
        ask_router,
        router: None,
        stand_in: opts.router,
        public_ports: host.public_ports,
        name: router_name(&endpoint_id(&profile.transport_secret)),
        backup_relay: host.backup_relay.clone(),
        tunnel_requested: opts.tunnel_requested,
        public_address: host.public_address,
        lan: opts.lan,
        lan_ip: None,
    };
    at.look();
    // (A computer without a network may get one: then it is asked.)
    if let Some(router) = at.router.as_mut() {
        router
            .answers(opts.mapping_wait.unwrap_or(Duration::from_secs(5)))
            .await;
    }
    let reach = at.look();

    // The relay, reachable at every URL that goes in an invite plus the
    // local one the server itself uses.
    let own_url = format!("http://{}", SocketAddr::new(local_ip, host.relay_port));
    let mut relay_urls = vec![own_url.clone()];
    for u in &reach.invite_relays {
        if !relay_urls.contains(u) && !reach.case_is_backup(u) {
            relay_urls.push(u.clone());
        }
    }
    let rules = RelayRules::Community {
        server: PeerId(endpoint_id(&profile.transport_secret)),
    };
    let relay_at = SocketAddr::new(bind_ip, host.relay_port);
    // Members know both ports, so it has to be these. Another program may
    // have one for a moment, or the server that has just stopped: closing
    // takes a moment longer than `stop` waits. So each is tried for a while.
    let start = Instant::now();
    let mut relay = loop {
        let urls = relay_urls.clone();
        match CommunityRelay::spawn_with_urls(relay_at, rules, |_| urls).await {
            Ok(relay) => break relay,
            Err(IrohError::PortInUse(_)) if start.elapsed() < PORT_WAIT => {
                tokio::time::sleep(TICK).await;
            }
            Err(e) => {
                return Err(CoreError::Network(format!(
                    "the relay could not start: {e}"
                )));
            }
        }
    };
    // With a backup relay the server makes that its home relay, so
    // members who can only reach the backup still reach the server.
    let home_relay = match &reach.case {
        Case::BackupRelay(url) => url.clone(),
        _ => own_url.clone(),
    };
    let start = Instant::now();
    let mut net = loop {
        let mut cfg = IrohConfig::new(profile.transport_secret, Some(home_relay.clone()));
        cfg.bind = vec![SocketAddr::new(bind_ip, host.quic_port)];
        match IrohTransport::bind(cfg).await {
            Ok(net) => break net,
            Err(IrohError::PortInUse(_)) if start.elapsed() < PORT_WAIT => {
                tokio::time::sleep(TICK).await;
            }
            Err(e) => {
                return Err(CoreError::Network(format!(
                    "the server could not start: {e}"
                )));
            }
        }
    };
    let _ = tokio::time::timeout(ONLINE_WAIT, net.online()).await;
    let local: PeerId = net.local_peer();

    let ports = (host.relay_port, host.quic_port);
    let dial = dial_of(local, &reach, local_ip, ports);
    if let Some(h) = profile.config.host.as_mut() {
        h.reachable_at = Some(server_info_from(&dial, &pooch_crypto::PublicKey([0; 32])));
        at.public_ports = public_ports(&reach).or(at.public_ports);
        h.public_ports = at.public_ports;
        profile.save_config()?;
    }
    let mut core = HostCore::new(profile, store, local, vec![TransportDial::Iroh(dial)])?;
    let (lifetime, uses) = default_policy(pooch_invite::CommunityMode::Direct);
    let needs_code = core.owner_code_missing();
    let link = if needs_code {
        String::new()
    } else {
        core.create_invite(lifetime, uses)?
    };

    let (cmd_tx, mut cmd_rx) = mpsc::channel::<HostCmd>(16);
    let (ev_tx, ev_rx) = mpsc::unbounded_channel();
    let (stop_tx, mut stop_rx) = oneshot::channel::<()>();
    let (reach_tx, reach_rx) = watch::channel(reach);
    let task = tokio::spawn(async move {
        let mut next_look = tokio::time::Instant::now() + LOOK_EVERY;
        let mut entered: Vec<oneshot::Sender<Result<(), CoreError>>> = Vec::new();
        let mut relay_members = RelayMembers::default();
        let mut next_tick = tokio::time::Instant::now();
        let start = Instant::now();
        // In ticks: what the seconds on a server that is too busy to tick
        // on time are measured by.
        let passed = move || (start.elapsed().as_millis() / TICK.as_millis()) as u64;
        let result: Result<(), CoreError> = loop {
            core.time_is(passed());
            if let Err(e) = go_out(&mut core, &mut net) {
                break Err(e);
            }
            while let Some(e) = core.next_event() {
                let _ = ev_tx.send(e);
            }
            tokio::select! {
                _ = &mut stop_rx => break Ok(()),
                ev = net.next_event() => match ev {
                    Some(ev) => core.handle(ev),
                    None => break Err(CoreError::Network("the server's network closed".into())),
                },
                cmd = cmd_rx.recv() => match cmd {
                    Some(HostCmd::CreateInvite { lifetime_secs, max_uses, reply }) => {
                        let _ = reply.send(core.create_invite(lifetime_secs, max_uses));
                    }
                    Some(HostCmd::RevokeInvites { reply }) => {
                        let _ = reply.send(core.revoke_invites());
                    }
                    Some(HostCmd::Status { reply }) => {
                        let _ = reply.send(HostStatus {
                            entries: core.store().len(),
                            connected: core.connected(),
                            open_invites: core.open_invites(),
                            file_limits: core.file_limits(),
                            files_used: core.files_used(),
                        });
                    }
                    Some(HostCmd::SetFileLimits { limits, reply }) => {
                        let _ = reply.send(core.set_file_limits(limits));
                    }
                    Some(HostCmd::SetPublicAddress { ip, reply }) => {
                        let before = std::mem::replace(&mut at.public_address, ip);
                        match core.settings(|h| h.public_address = ip) {
                            Ok(()) => {
                                next_look = tokio::time::Instant::now();
                                entered.push(reply);
                            }
                            Err(e) => {
                                // A later save mustn't keep it after all.
                                at.public_address = before;
                                let _ = core.settings(|h| h.public_address = before);
                                let _ = reply.send(Err(e));
                            }
                        }
                    }
                    None => {}
                },
                _ = tokio::time::sleep_until(next_look) => {
                    next_look = tokio::time::Instant::now() + LOOK_EVERY;
                    let now = at.look();
                    let moved = {
                        let was = reach_tx.borrow();
                        was.case != now.case
                            || was.entered != now.entered
                            || was.invite_relays != now.invite_relays
                            || was.invite_direct != now.invite_direct
                    };
                    // A router that is still at it: better told once, and
                    // whole, than twice.
                    let wait = entered.is_empty()
                        && at.router.as_mut().is_some_and(Router::may_take_longer);
                    let silent = |r: &ReachReport| r.router_silent();
                    let answered = silent(&reach_tx.borrow()) != silent(&now);
                    if moved && wait {
                        next_look = tokio::time::Instant::now() + Duration::from_secs(1);
                    } else if moved {
                        let ours: Vec<String> = now
                            .invite_relays
                            .iter()
                            .filter(|u| !now.case_is_backup(u))
                            .cloned()
                            .collect();
                        if let Err(e) = relay.answer_to(&ours) {
                            eprintln!("pooch: {e}");
                        }
                        let dial = dial_of(local, &now, local_ip, ports);
                        let info = server_info_from(&dial, &pooch_crypto::PublicKey([0; 32]));
                        at.public_ports = public_ports(&now).or(at.public_ports);
                        let ports = at.public_ports;
                        // (Only for the next start and for the owner's
                        // notes: a full disk is no reason to stop.)
                        if let Err(e) = core.settings(|h| {
                            h.reachable_at = Some(info);
                            h.public_ports = ports;
                        }) {
                            eprintln!("pooch: {e}");
                        }
                        core.set_dials(vec![TransportDial::Iroh(dial)]);
                        let _ = ev_tx.send(HostEvent::Moved { to: now.summary() });
                        reach_tx.send_replace(now);
                    } else if answered {
                        // (Only what is said here about the router.)
                        reach_tx.send_replace(now);
                    }
                    for reply in entered.drain(..) {
                        let _ = reply.send(Ok(()));
                    }
                }
                _ = tokio::time::sleep_until(next_tick) => {
                    core.on_tick();
                    next_tick += TICK;
                    if let Some(members) = relay_members.changed(&core) {
                        relay.set_members(members);
                    }
                }
            }
            while let Some(ev) = net.poll_event() {
                core.time_is(passed());
                core.handle(ev);
            }
        };
        // Persist anything left before shutting down.
        let flushed = core.drain().map(|_| ());
        let ports_back = async {
            if let Some(router) = at.router.take() {
                router.close().await;
            }
        };
        let quiet = async {
            net.shutdown().await;
            relay.shutdown().await;
        };
        tokio::join!(ports_back, quiet);
        result.and(flushed)
    });
    Ok(RunningHost {
        link,
        needs_code,
        reach: reach_rx,
        relay_url: own_url,
        dir: dir.to_path_buf(),
        cmd: cmd_tx,
        events: ev_rx,
        stop: Some(stop_tx),
        task,
    })
}

/// Runs a member-run backup relay (ladder step 2) until `stop` resolves.
pub async fn run_backup_relay(
    bind: SocketAddr,
    public_url: Option<String>,
    stop: impl std::future::Future<Output = ()>,
    announce: impl FnOnce(&str),
) -> Result<(), CoreError> {
    let relay = CommunityRelay::spawn_with_urls(bind, RelayRules::Open, |addr| {
        let mut urls = Vec::new();
        if let Some(u) = public_url {
            urls.push(u);
        }
        urls.push(format!(
            "http://{}",
            SocketAddr::new(local_reach(addr.ip()), addr.port())
        ));
        urls
    })
    .await
    .map_err(|e| CoreError::Network(e.to_string()))?;
    announce(relay.url());
    stop.await;
    relay.shutdown().await;
    Ok(())
}

/// The owner identity of a member profile directory (for `agent add`).
pub fn identity_of(dir: &Path) -> Result<IdentityId, CoreError> {
    let cfg = crate::profile::read_config(dir)?;
    parse_hash(&cfg.identity).ok_or_else(|| CoreError::corrupt("profile.json", "identity"))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use pooch_transport::{DialInfo, Transport, TransportEvent};
    use pooch_transport_mem::MemNetwork;

    use super::*;
    use crate::Out;

    /// Sends as many frames as it was told that there is room for, or fifty.
    struct Careful {
        to: PeerId,
        room: Option<usize>,
        sent: usize,
    }

    impl Core for Careful {
        fn handle(&mut self, _: TransportEvent) {}
        fn on_tick(&mut self) {}
        fn room(&mut self, of: &dyn Fn(&PeerId) -> usize) {
            self.room = Some(of(&self.to));
        }
        fn drain(&mut self) -> Result<Vec<Out>, CoreError> {
            let many = self.room.take().unwrap_or(50);
            self.sent += many;
            let (to, bytes) = (self.to, vec![1]);
            Ok(vec![Out::Send { to, bytes }; many])
        }
    }

    /// The server's loop goes through here each time. Without the question
    /// a core thinks that there is room without end, and parts of a long
    /// statement to somebody with a slow connection get lost.
    #[test]
    fn a_core_hears_how_much_room_there_is() {
        let net = MemNetwork::new(1);
        let (peer, to) = (PeerId([1; 32]), PeerId([2; 32]));
        let (mut here, mut there) = (net.add_node(peer), net.add_node(to));
        let addr = Vec::new();
        here.connect(&DialInfo { peer: to, addr }).unwrap();
        net.advance();
        net.set_queue(Some(3));
        let mut core = Careful {
            to,
            room: None,
            sent: 0,
        };
        let mut came = 0;
        for _ in 0..4 {
            go_out(&mut core, &mut here).unwrap();
            for _ in 0..3 {
                net.advance();
            }
            while let Some(e) = there.poll_event() {
                came += usize::from(matches!(e, TransportEvent::Frame { .. }));
            }
        }
        assert!(came > 3 && came == core.sent, "{came} of {}", core.sent);
    }
}
