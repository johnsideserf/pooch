//! Whatever links somebody pastes, a member gets back to a server that
//! answers at an address they know ([`crate::places`]), within a few calls.
//! The network here is made up: what each address does is written down.
#![allow(clippy::unwrap_used)]

use std::path::{Path, PathBuf};

use pooch_invite::{Invite, IrohDial, TransportDial};
use pooch_transport::{DialInfo, Frame, GoneReason, PeerId, TransportEvent};
use pooch_transport_iroh::DialAddr;

use crate::control::Control;
use crate::member::{AuthState, MemberCore};
use crate::memnet::MemCommunity;
use crate::places::Place;
use crate::profile::{Profile, read_config};
use crate::setup::{dial_info, statement_key};
use crate::{Core, Out};

/// The server is there.
const HERE: &str = "192.168.1.1:1";
/// Nobody is there any more.
const GONE: &str = "192.168.1.2:1";
/// Passes on the handshake, and then nothing.
const FORWARDER: &str = "203.0.113.1:1";
/// As the one before, but the welcome still comes through.
const NEARLY: &str = "203.0.113.2:1";
/// A call there ends without a word.
const MUTE: &str = "203.0.113.3:1";
/// Nobody was ever there.
const NOBODY: &str = "203.0.113.4:1";

fn at(direct: &str) -> Place {
    Place {
        relays: vec![format!("http://{direct}")],
        direct: vec![direct.into()],
    }
}

/// How a call goes.
#[derive(Clone, Copy, Debug, PartialEq)]
enum End {
    Answers,
    Handshake,
    Welcome,
    Nothing,
    Fails,
}

struct World {
    _data: tempfile::TempDir,
    dir: PathBuf,
    link: String,
    genesis: Vec<u8>,
    core: Option<MemberCore>,
    /// The call under way, and the tick at which it ends.
    call: Option<(End, u32)>,
    tick: u32,
    /// What was called, one after the other.
    called: Vec<DialAddr>,
    seed: u64,
}

impl World {
    /// A member of a server that said it is at `now`, and before at
    /// `before`.
    fn new(seed: u64, now: &str, before: &[&str]) -> World {
        let data = tempfile::tempdir().unwrap();
        let mut c = MemCommunity::new(data.path(), "pack", 7000 + seed).unwrap();
        let link = c.invite(None).unwrap();
        c.join("bob", &link, None).unwrap();
        c.settle(2000).unwrap();
        let dir = c.nodes["bob"].dir.clone();
        let genesis = {
            let s = c.nodes["bob"].core.store();
            s.get(&s.community()).unwrap().bytes().to_vec()
        };
        drop(c);
        let mut cfg = read_config(&dir).unwrap();
        (cfg.server.relays, cfg.server.direct) = (at(now).relays, at(now).direct);
        cfg.server_said = true;
        cfg.earlier = before.iter().map(|b| at(b)).collect();
        std::fs::write(dir.join("profile.json"), serde_json::to_vec(&cfg).unwrap()).unwrap();
        let mut w = World {
            _data: data,
            dir,
            link,
            genesis,
            core: None,
            call: None,
            tick: 0,
            called: Vec::new(),
            seed: seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1,
        };
        w.start();
        w
    }

    fn start(&mut self) {
        self.core = None;
        self.call = None;
        let (profile, store) = Profile::open(Path::new(&self.dir)).unwrap();
        let server = dial_info(&profile.config.server).unwrap();
        let key = statement_key(&profile.config.server).unwrap();
        let core = MemberCore::new(profile, store, PeerId([5; 32]), server, key, false);
        self.core = Some(core.unwrap());
    }

    fn core(&mut self) -> &mut MemberCore {
        self.core.as_mut().unwrap()
    }

    fn below(&mut self, n: u64) -> u64 {
        self.seed ^= self.seed << 13;
        self.seed ^= self.seed >> 7;
        self.seed ^= self.seed << 17;
        self.seed % n
    }

    /// The link of this community and server, with other addresses.
    fn link(&self, relays: &[&str], direct: &[&str]) -> String {
        let mut i = Invite::from_link(&self.link).unwrap();
        for t in &mut i.transports {
            if let TransportDial::Iroh(d) = t {
                *d = IrohDial {
                    endpoint: d.endpoint,
                    relays: relays.iter().map(|r| r.to_string()).collect(),
                    direct: direct.iter().map(|d| d.parse().unwrap()).collect(),
                };
            }
        }
        i.to_link()
    }

    /// Pastes a link, as the app does it: a call under way is given up, and
    /// nobody says so ([`crate::net::Session::redial`]).
    fn paste(&mut self, link: &str) {
        self.core().look_at(link).unwrap();
        if *self.core().auth() == AuthState::Offline {
            self.call = None;
            self.core().dial_soon();
        }
    }

    fn how(&self, d: &DialAddr) -> End {
        // What the transport makes of it: an error, and no event.
        if d.relay.as_ref().is_some_and(|r| !r.starts_with("http")) {
            return End::Nothing;
        }
        let to = |a: &str| {
            d.direct.iter().any(|d| d.to_string() == a)
                || d.relay
                    .as_ref()
                    .is_some_and(|r| *r == format!("http://{a}"))
        };
        match () {
            () if to(HERE) => End::Answers,
            () if to(NEARLY) => End::Welcome,
            () if to(FORWARDER) => End::Handshake,
            () if to(MUTE) => End::Nothing,
            () => End::Fails,
        }
    }

    fn says(&mut self, c: Control) {
        let from = self.core().server_peer();
        let frame = Frame::new(c.to_frame()).unwrap();
        self.core().handle(TransportEvent::Frame { from, frame });
    }

    fn step(&mut self) {
        self.tick += 1;
        if let Some((end, due)) = self.call
            && self.tick >= due
        {
            self.call = None;
            let peer = self.core().server_peer();
            if matches!(end, End::Answers | End::Handshake | End::Welcome) {
                let inbound = false;
                self.core().handle(TransportEvent::PeerUp { peer, inbound });
            }
            if matches!(end, End::Answers | End::Welcome) {
                let key = statement_key(&self.core().profile().config.server).unwrap();
                let identity = self.core().identity();
                let genesis = self.genesis.clone();
                self.says(Control::Welcome {
                    genesis,
                    statement_key: key,
                    identity,
                    mls_welcome: Vec::new(),
                });
            }
            match end {
                End::Answers => self.says(Control::Addresses {
                    relays: at(HERE).relays,
                    direct: vec![HERE.parse().unwrap()],
                }),
                End::Nothing => {}
                _ => {
                    let reason = GoneReason::Closed;
                    self.core()
                        .handle(TransportEvent::PeerGone { peer, reason });
                }
            }
        }
        self.core().on_tick();
        for o in self.core().drain().unwrap() {
            if let Out::Connect(DialInfo { addr, .. }) = o
                && self.call.is_none()
            {
                let d = DialAddr::decode(&addr).unwrap();
                let end = self.how(&d);
                let takes = match end {
                    // The transport takes the next call at once.
                    End::Nothing => 0,
                    End::Answers => 1 + self.below(20) as u32,
                    _ => 1 + self.below(200) as u32,
                };
                // (A call that ends without a word is made again, and is one
                // try. That has an end too: see `arrives`.)
                if end != End::Nothing || self.called.last() != Some(&d) {
                    self.called.push(d);
                }
                self.call = (takes > 0).then(|| (end, self.tick + takes));
            }
        }
    }

    fn online(&self) -> bool {
        *self.core.as_ref().unwrap().auth() == AuthState::Ready && self.call.is_none()
    }

    /// Steps until the member is in and heard where the server is.
    fn arrives(&mut self) {
        for _ in 0..3000 {
            self.step();
            if self.online() && self.core().profile().config.server.direct == [HERE] {
                return;
            }
        }
        panic!("never got there: {:?}", self.called);
    }

    fn config(&mut self) -> crate::profile::ProfileConfig {
        self.core().profile().config.clone()
    }
}

/// The first relay of a real link is changed to `x`, and nothing else.
#[test]
fn a_link_with_an_unreadable_relay_keeps_nobody_out() {
    let mut w = World::new(1, HERE, &[]);
    let link = w.link(&["x"], &[NOBODY]);
    w.paste(&link);
    w.arrives();
    assert!(w.called.len() <= 2, "{:?}", w.called);
    // Nor after a start, with the link still on trial.
    let mut w = World::new(2, HERE, &[]);
    let link = w.link(&["x"], &[NOBODY]);
    w.paste(&link);
    w.start();
    w.arrives();
    assert!(w.called.len() <= 2, "{:?}", w.called);
    assert_eq!(w.config().on_trial, None);
}

/// The server's own key was proven, and then nothing came. Or the call
/// ended, and nobody said so.
#[test]
fn a_link_to_a_forwarder_keeps_nobody_out() {
    for (n, place) in [FORWARDER, NEARLY, MUTE].into_iter().enumerate() {
        let mut w = World::new(10 + n as u64, HERE, &[]);
        let link = w.link(&[], &[place]);
        w.paste(&link);
        w.arrives();
        assert!(w.called.len() <= 2, "{place}: {:?}", w.called);
        assert_eq!(w.config().server.direct, [HERE]);
    }
}

#[test]
fn a_link_pasted_while_connected_changes_nothing() {
    let mut w = World::new(20, HERE, &[GONE]);
    w.arrives();
    let good = w.config();
    let link = w.link(&["x"], &[FORWARDER]);
    w.paste(&link);
    assert_eq!(w.config(), good);
    // The connection ends: the known address is called, and no other.
    w.called.clear();
    let peer = w.core().server_peer();
    let reason = GoneReason::Closed;
    w.core().handle(TransportEvent::PeerGone { peer, reason });
    w.arrives();
    assert_eq!(w.called.len(), 1);
    assert_eq!(w.called[0].direct, [HERE.parse().unwrap()]);
}

/// A server that is hostile, or has a fault, names a relay that can't be
/// read. That must not keep the profile from opening.
#[test]
fn what_cant_be_called_is_never_kept() {
    let mut w = World::new(30, HERE, &[]);
    w.arrives();
    for relay in [
        "x",
        "ftp://192.168.1.1:1",
        "http://u@192.168.1.1:1",
        "http://192.168.1.1:1/a",
    ] {
        w.says(Control::Addresses {
            relays: vec![relay.into(), at(GONE).relays[0].clone()],
            direct: vec![HERE.parse().unwrap()],
        });
        assert_eq!(w.config().server.relays, at(GONE).relays, "{relay}");
    }
    // Nothing in it that can be called: that is no news.
    w.says(Control::Addresses {
        relays: vec!["x".into()],
        direct: Vec::new(),
    });
    assert_eq!(w.config().server.relays, at(GONE).relays);
    let link = w.link(&["x", "https://relay.example"], &[NOBODY]);
    w.start();
    w.paste(&link);
    let trial = w.config().on_trial.unwrap();
    assert_eq!(trial.relays, ["https://relay.example"]);
}

/// The promise, with everything at once: false links of every kind, pasted
/// again and again, calls that end in every way, and restarts.
#[test]
fn a_known_address_is_always_called_within_a_few_tries() {
    let runs = 90;
    for seed in 0..runs {
        // At the address the member knows, or at one from before.
        let (now, before, most) = match seed % 3 {
            0 => (HERE, vec![GONE], 2),
            1 => (GONE, vec![HERE], 4),
            _ => (GONE, vec![NOBODY, HERE], 4),
        };
        let mut w = World::new(100 + seed, now, &before);
        let places = [FORWARDER, NEARLY, MUTE, NOBODY, GONE];
        let relays = [
            "x",
            "http://203.0.113.9:1",
            "http://203.0.113.1:1",
            "ftp://a",
        ];
        let mut since_start = 0;
        let mut quiet = 0;
        let mut pasted = 1;
        let first = w.below(5) as usize;
        let first = w.link(&[], &[places[first]]);
        w.paste(&first);
        for _ in 0..6000 {
            let before = w.called.len();
            w.step();
            since_start += w.called.len() - before;
            if w.online() {
                break;
            }
            assert!(since_start <= most, "seed {seed}: {:?}", w.called);
            quiet += 1;
            // (Nobody is so quick that no call ever comes to its end, and a
            // server that is there answers before the next link is pasted.)
            let answers = matches!(w.call, Some((End::Answers, _)));
            if quiet < 40 || answers || w.below(30) > 0 {
                continue;
            }
            quiet = 0;
            if w.below(5) == 0 {
                w.start();
                since_start = 0;
            } else {
                let (r, d) = (w.below(5) as usize, w.below(5) as usize);
                let r: Vec<&str> = relays.get(r).copied().into_iter().collect();
                let link = w.link(&r, &[places[d]]);
                w.paste(&link);
                pasted += 1;
            }
        }
        assert!(w.online(), "seed {seed}, {pasted} links: {:?}", w.called);
        w.arrives();
        assert_eq!(w.config().on_trial, None, "seed {seed}");
        if seed % 3 == 0 {
            assert!(w.called.len() <= 2, "over all starts: {:?}", w.called);
        }
    }
}
