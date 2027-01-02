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
/// Passes on all that is small: the connection stays up, and the server's
/// answer never comes.
const STALLS: &str = "203.0.113.5:1";
/// As the one before, but the welcome still comes through.
const LURES: &str = "203.0.113.6:1";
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
    /// Up, and then nothing.
    Stalls,
    /// Up and welcomed, and then nothing.
    Lures,
}

struct World {
    _data: tempfile::TempDir,
    dir: PathBuf,
    link: String,
    genesis: Vec<u8>,
    core: Option<MemberCore>,
    /// The call under way, and the tick at which it ends.
    call: Option<(End, u32)>,
    /// The connection that is up.
    up: Option<End>,
    /// It was ended from here, and that is heard with the next step.
    gone: bool,
    /// How many ticks after a connection is up the server answers.
    busy: u32,
    /// When it does.
    answer: Option<u32>,
    /// A command that is over soon.
    command: bool,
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
            up: None,
            gone: false,
            busy: 0,
            answer: None,
            command: false,
            tick: 0,
            called: Vec::new(),
            seed: seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1,
        };
        w.start();
        w
    }

    fn start(&mut self) {
        self.core = None;
        (self.call, self.up, self.gone, self.answer) = (None, None, false, None);
        let (profile, store) = Profile::open(Path::new(&self.dir)).unwrap();
        let server = dial_info(&profile.config.server).unwrap();
        let key = statement_key(&profile.config.server).unwrap();
        let core = MemberCore::new(profile, store, PeerId([5; 32]), server, key, false);
        let mut core = core.unwrap();
        if self.command {
            core.call_everywhere();
        }
        self.core = Some(core);
    }

    /// The server put this member out, and said so.
    fn put_out(&mut self) {
        let mut cfg = self.config();
        cfg.ended = Some("member.removed".into());
        self.core = None;
        let text = serde_json::to_vec(&cfg).unwrap();
        std::fs::write(self.dir.join("profile.json"), text).unwrap();
        self.start();
    }

    /// The transport hangs up.
    fn hang_up(&mut self) {
        self.call = None;
        self.answer = None;
        self.gone |= self.up.take().is_some();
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
            self.hang_up();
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
            () if to(STALLS) => End::Stalls,
            () if to(LURES) => End::Lures,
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

    fn welcome(&mut self) {
        let statement_key = statement_key(&self.core().profile().config.server).unwrap();
        let identity = self.core().identity();
        let genesis = self.genesis.clone();
        self.says(Control::Welcome {
            genesis,
            statement_key,
            identity,
            mls_welcome: Vec::new(),
        });
    }

    fn step(&mut self) {
        self.tick += 1;
        let peer = self.core().server_peer();
        let inbound = false;
        let reason = GoneReason::Closed;
        if std::mem::take(&mut self.gone) {
            let reason = reason.clone();
            self.core()
                .handle(TransportEvent::PeerGone { peer, reason });
        }
        if self.answer.is_some_and(|at| self.tick >= at) {
            self.answer = None;
            self.welcome();
            self.says(Control::Addresses {
                relays: at(HERE).relays,
                direct: vec![HERE.parse().unwrap()],
            });
        }
        if let Some((end, due)) = self.call
            && self.tick >= due
        {
            self.call = None;
            if !matches!(end, End::Fails | End::Nothing) {
                self.core().handle(TransportEvent::PeerUp { peer, inbound });
            }
            if matches!(end, End::Welcome | End::Lures) {
                self.welcome();
            }
            match end {
                End::Answers => {
                    self.up = Some(end);
                    self.answer = Some(self.tick + self.busy);
                }
                End::Stalls | End::Lures => self.up = Some(end),
                End::Nothing => {}
                _ => self
                    .core()
                    .handle(TransportEvent::PeerGone { peer, reason }),
            }
        }
        self.core().on_tick();
        for o in self.core().drain().unwrap() {
            match o {
                Out::Disconnect(_) => self.hang_up(),
                // (While one is up or under way, another isn't made.)
                Out::Connect(DialInfo { addr, .. }) if self.call.is_none() && self.up.is_none() => {
                    self.call_to(DialAddr::decode(&addr).unwrap());
                }
                _ => {}
            }
        }
    }

    fn call_to(&mut self, d: DialAddr) {
        let end = self.how(&d);
        let takes = match end {
            // The transport takes the next call at once.
            End::Nothing => 0,
            End::Answers => 1 + self.below(20) as u32,
            _ => 1 + self.below(200) as u32,
        };
        // (A call that ends without a word is made again, and is one try.
        // That has an end too: see `arrives`.)
        if end != End::Nothing || self.called.last() != Some(&d) {
            self.called.push(d);
        }
        self.call = (takes > 0).then(|| (end, self.tick + takes));
    }

    fn online(&self) -> bool {
        *self.core.as_ref().unwrap().auth() == AuthState::Ready && self.up == Some(End::Answers)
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
/// ended, and nobody said so. Or the connection stays up, and the answer
/// never comes: that state had no end.
#[test]
fn a_link_to_a_forwarder_keeps_nobody_out() {
    for (n, place) in [FORWARDER, NEARLY, MUTE, STALLS, LURES]
        .into_iter()
        .enumerate()
    {
        let mut w = World::new(10 + n as u64, HERE, &[]);
        let link = w.link(&[], &[place]);
        w.paste(&link);
        w.arrives();
        assert!(w.called.len() <= 2, "{place}: {:?}", w.called);
        assert_eq!(w.config().server.direct, [HERE]);
    }
}

/// Somebody who was put out comes back with a link, and it is a false one.
#[test]
fn coming_back_with_a_false_link_ends_too() {
    for (n, place) in [STALLS, LURES].into_iter().enumerate() {
        let mut w = World::new(40 + n as u64, HERE, &[]);
        w.put_out();
        let bad = w.link(&[], &[place]);
        w.core().rejoin(&bad).unwrap();
        w.arrives();
        assert!(w.called.len() <= 2, "{place}: {:?}", w.called);
        assert!(matches!(w.core().rejoin_result(), Some(Ok(()))));
    }
}

/// A good link is taken while a false one still holds the line: after a
/// removal, and for somebody who is in.
#[test]
fn a_good_link_isnt_kept_waiting_by_a_false_one() {
    for (n, place) in [STALLS, STALLS, LURES].into_iter().enumerate() {
        let out = n == 1;
        let mut w = World::new(50 + n as u64, GONE, &[]);
        if out {
            w.put_out();
        }
        let (bad, good) = (w.link(&[], &[place]), w.link(&[], &[HERE]));
        let paste = |w: &mut World, link: &str| {
            if out {
                w.core().rejoin(link).unwrap();
            } else {
                w.paste(link);
            }
        };
        paste(&mut w, &bad);
        while w.up.is_none() {
            w.step();
        }
        let from = w.tick;
        paste(&mut w, &good);
        w.arrives();
        // (At most one call to the known address comes in between.)
        assert!(w.called.len() <= 3, "{:?}", w.called);
        assert!(w.tick - from < 500, "{} ticks", w.tick - from);
    }
}

/// Giving up on a link hangs up, and then "Check again" asks where the
/// server is known to be, with its one call.
#[test]
fn checking_again_asks_the_known_address() {
    for (n, place) in [STALLS, GONE, NOBODY].into_iter().enumerate() {
        let mut w = World::new(60 + n as u64, HERE, &[]);
        w.put_out();
        let bad = w.link(&[], &[place]);
        w.core().rejoin(&bad).unwrap();
        for _ in 0..3 {
            w.step();
        }
        // (For one of them the call has come to its end by then.)
        while place == STALLS && w.up.is_none() {
            w.step();
        }
        w.core().cancel_rejoin();
        w.step();
        assert_eq!((w.call, w.up), (None, None), "{place}: it hung up");
        w.called.clear();
        w.core().check_again();
        w.arrives();
        assert_eq!(w.called.len(), 1, "{place}: {:?}", w.called);
    }
}

/// An honest server that is so busy, or so far away, that its answer takes
/// over a minute. It gets more time with each call, or it would be hung up
/// on for ever.
#[test]
fn a_slow_server_is_given_more_time_each_time() {
    for known in [true, false] {
        let mut w = World::new(70, if known { HERE } else { GONE }, &[]);
        w.busy = 1500;
        if !known {
            let link = w.link(&[], &[HERE]);
            w.paste(&link);
        }
        for _ in 0..10_000 {
            w.step();
            if w.online() {
                break;
            }
        }
        assert!(w.online(), "{known}: {:?}", w.called);
        assert!(w.called.len() <= 6, "{known}: {:?}", w.called);
    }
}

/// A server that names no address, or none that is of use here, isn't hung
/// up on for that.
#[test]
fn a_server_without_a_usable_address_is_left_alone() {
    let mut w = World::new(80, HERE, &[]);
    let link = w.link(&[], &[LURES]);
    w.paste(&link);
    while w.up.is_none() {
        w.step();
    }
    w.says(Control::Addresses {
        relays: vec!["x".into()],
        direct: Vec::new(),
    });
    for _ in 0..3000 {
        w.step();
    }
    assert_eq!(w.up, Some(End::Lures));
    assert_eq!(w.called.len(), 1);
}

/// A command waits for one call, or a little longer. The server is at an
/// earlier address.
#[test]
fn a_command_finds_an_earlier_address_with_its_first_call() {
    let mut w = World::new(90, GONE, &[NOBODY, HERE]);
    w.command = true;
    w.start();
    w.arrives();
    assert_eq!(w.called.len(), 1, "{:?}", w.called);
    // With a false link on trial, also without that: by the second start.
    let mut w = World::new(91, GONE, &[HERE]);
    let bad = w.link(&[], &[NOBODY]);
    w.paste(&bad);
    for start in 0..2 {
        if start > 0 {
            w.start();
        }
        let until = w.called.len() + 2;
        while !w.online() && (w.called.len() < until || w.call.is_some()) {
            w.step();
        }
    }
    assert!(w.online(), "{:?}", w.called);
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
    w.hang_up();
    w.step();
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
            1 => (GONE, vec![HERE], 2),
            _ => (GONE, vec![NOBODY, HERE], 2),
        };
        let mut w = World::new(100 + seed, now, &before);
        let places = [FORWARDER, NEARLY, MUTE, NOBODY, GONE, STALLS, LURES];
        let relays = [
            "x",
            "http://203.0.113.9:1",
            "http://203.0.113.1:1",
            "ftp://a",
        ];
        let mut since_start = 0;
        let mut quiet = 0;
        let mut pasted = 1;
        let first = w.below(7) as usize;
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
            let answers = matches!(w.call, Some((End::Answers, _))) || w.up == Some(End::Answers);
            if quiet < 40 || answers || w.below(30) > 0 {
                continue;
            }
            quiet = 0;
            if w.below(5) == 0 {
                w.start();
                since_start = 0;
            } else {
                let (r, d) = (w.below(5) as usize, w.below(7) as usize);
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
