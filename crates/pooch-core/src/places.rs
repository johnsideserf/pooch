//! Where a member looks for the server.
//!
//! A home's address changes, and whoever only knows the old one is cut off.
//! Three things are kept apart in the profile, so that one address that
//! still works is enough to learn the rest. (If the only known one stops at
//! once, the server's news can't arrive any more, and a new link is needed.)
//!
//! - **The current place** ([`ProfileConfig::server`]). The server says it
//!   itself after every sign-in and whenever it changes
//!   (`Control::Addresses`).
//! - **Earlier places**, which the server itself named before: an address
//!   may come back, or still be right at home. At most [`MOST_EARLIER`].
//! - **A place on trial**, from an invite link that somebody pasted who is
//!   in already. Anybody can write such a link. So it is only ever tried
//!   in turn with the known places (`Calls`), never instead of them, and it
//!   is gone as soon as the server says where it is.
//!
//! What a link or the server names is looked through first
//! ([`Place::named`]): a relay's address that can't be called is dropped.
//!
//! The server's key ([`ServerInfo::endpoint`](crate::profile::ServerInfo))
//! never changes here, and every connection proves it. Whoever is at a wrong
//! address can't pose as the server; what they can learn is in the threat
//! model (§6.17a).

use std::net::SocketAddr;

use pooch_invite::IrohDial;
use pooch_transport::{DialInfo, PeerId};
use pooch_transport_iroh::{DialAddr, is_relay_url};
use serde::{Deserialize, Serialize};

use crate::error::CoreError;
use crate::profile::{ProfileConfig, parse_hex32};

/// Earlier places kept.
pub const MOST_EARLIER: usize = 3;
/// Relays in one place, as in an invite link.
pub const MOST_RELAYS: usize = 4;
/// Direct addresses in one place, as in an invite link.
pub const MOST_DIRECT: usize = 8;
/// Bytes of a relay's URL.
pub const MOST_URL: usize = 256;

/// Addresses that belong together.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Place {
    /// Relay URLs, best first.
    pub relays: Vec<String>,
    /// Direct UDP addresses.
    pub direct: Vec<String>,
}

impl Place {
    /// From an invite link's.
    pub fn of(dial: &IrohDial) -> Place {
        Place::named(&dial.relays, &dial.direct)
    }

    /// What somebody else named, a link or the server: without the relays
    /// that can't be called ([`relays`]). Everything that comes from outside
    /// goes through here.
    pub fn named(named: &[String], direct: &[SocketAddr]) -> Place {
        Place {
            relays: relays(named),
            direct: direct.iter().map(|a| a.to_string()).collect(),
        }
    }

    /// All of it is in `other` too.
    fn within(&self, other: &Place) -> bool {
        self.relays.iter().all(|r| other.relays.contains(r))
            && self.direct.iter().all(|d| other.direct.contains(d))
    }

    fn is_empty(&self) -> bool {
        self.relays.is_empty() && self.direct.is_empty()
    }

    /// Only this very computer: the host's own app, whose way to its server
    /// is always the same, whatever the network does.
    fn is_here(&self) -> bool {
        let relays = self.relays.iter().filter_map(|r| r.strip_prefix("http://"));
        let mut all = relays.chain(self.direct.iter().map(String::as_str));
        !self.is_empty() && all.all(|a| a.starts_with("127.0.0.1:"))
    }
}

/// The relays among `named` that can be called: a plain web address of a
/// computer, with nothing else in it. One that can't be read would end every
/// call before it begins, and a path in it would be asked for on whatever
/// computer it names.
pub fn relays(named: &[String]) -> Vec<String> {
    named.iter().filter(|r| is_relay_url(r)).cloned().collect()
}

/// `first`, then what else is in `more`.
fn joined<'a>(first: &'a [String], more: impl Iterator<Item = &'a String>) -> Vec<&'a String> {
    let mut all: Vec<&String> = first.iter().collect();
    for a in more {
        if !all.contains(&a) {
            all.push(a);
        }
    }
    all
}

impl ProfileConfig {
    fn current(&self) -> Place {
        Place {
            relays: self.server.relays.clone(),
            direct: self.server.direct.clone(),
        }
    }

    fn go_to(&mut self, p: Place) {
        self.server.relays = p.relays;
        self.server.direct = p.direct;
    }

    /// The server said where it can be reached, which ends a trial. `None` if
    /// that is of no use here; otherwise whether there is something to save.
    pub(crate) fn server_is_at(&mut self, place: Place) -> Option<bool> {
        let now = self.current();
        if place.is_empty() || place.is_here() || now.is_here() {
            return None;
        }
        self.trial_called = false;
        let tried = self.on_trial.take().is_some();
        if place == now {
            return Some(!std::mem::replace(&mut self.server_said, true) || tried);
        }
        self.earlier.retain(|p| !p.within(&place));
        // What only a link said isn't worth keeping.
        if self.server_said && !now.within(&place) {
            self.earlier.insert(0, now);
            self.earlier.truncate(MOST_EARLIER);
        }
        self.go_to(place);
        self.server_said = true;
        Some(true)
    }

    /// Every address the server is called at, as far as it is given as a
    /// number.
    pub(crate) fn all_addrs(&self) -> Vec<SocketAddr> {
        let places = self.earlier.iter().chain(&self.on_trial);
        let mut all = crate::setup::server_addrs(&self.server);
        for p in places {
            let mut there = self.server.clone();
            (there.relays, there.direct) = (p.relays.clone(), p.direct.clone());
            all.extend(crate::setup::server_addrs(&there));
        }
        all
    }

    /// Puts a link's addresses on trial. False if there is nothing to try.
    pub(crate) fn try_place(&mut self, place: Place) -> bool {
        if place.is_empty() || self.current().is_here() {
            return false;
        }
        self.on_trial = Some(place);
        true
    }

    /// Whom to call, and where, when it is `turn`'s turn.
    pub(crate) fn dial(&self, turn: Turn) -> Result<DialInfo, CoreError> {
        let peer = parse_hex32(&self.server.endpoint)
            .ok_or_else(|| CoreError::corrupt("profile.json", "server endpoint"))?;
        let (relays, direct, n) = match (turn, &self.on_trial) {
            (Turn::Trial(n), Some(p)) => (
                joined(&p.relays, [].iter()),
                joined(&p.direct, [].iter()),
                n,
            ),
            (Turn::Known(n, true) | Turn::Trial(n), _) => {
                let more = &self.earlier;
                (
                    joined(&self.server.relays, more.iter().flat_map(|p| &p.relays)),
                    joined(&self.server.direct, more.iter().flat_map(|p| &p.direct)),
                    n,
                )
            }
            (Turn::Known(n, false), _) => (
                joined(&self.server.relays, [].iter()),
                joined(&self.server.direct, [].iter()),
                n,
            ),
        };
        let relay = (!relays.is_empty()).then(|| relays[n as usize % relays.len()].clone());
        let direct = direct.iter().filter_map(|a| a.parse::<SocketAddr>().ok());
        Ok(DialInfo {
            peer: PeerId(peer),
            addr: DialAddr {
                relay,
                direct: direct.collect(),
            }
            .encode(),
        })
    }
}

/// Which addresses a call goes to, and how many of that kind were over
/// before it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Turn {
    /// The known ones. First the current place alone: whoever has an earlier
    /// address now needn't hear of us while that works. Then (`true`) all of
    /// them together, with another relay each time.
    Known(u32, bool),
    /// The place on trial.
    Trial(u32),
}

/// A call that nobody hears of again is over after this many ticks. (The
/// transport itself gives up after 10 s.)
const LOST: u64 = 300;

/// How long a connection may be up without the server's answer: 30 s, as the
/// server itself gives a member to sign in.
///
/// Nothing smaller counts as a sign of life. Whoever passes packets on can
/// pass the small ones, and hold the connection up with them for ever. But
/// an honest server may be busy or far away, so each call of the same kind
/// that ends like this gets twice the time of the one before, up to
/// 4 minutes.
const ANSWER: u64 = 600;
const MOST_DOUBLED: u32 = 3;

/// Whose turn it is. A place on trial and the known ones take turns, whatever
/// becomes of a call: it may fail, be given up for the next one, end without
/// a word, or reach somebody who passes on the server's own key and then
/// nothing more. Only the server's word on where it is starts this anew. So
/// no link, however often it is pasted, keeps the known places from being
/// called.
#[derive(Debug, Default)]
pub(crate) struct Calls {
    known: u32,
    trial: u32,
    /// The last one went to the place on trial.
    last_was_trial: bool,
    /// The one under way, and the tick at which it began.
    out: Option<(Turn, u64)>,
    /// The server said on this connection where it is.
    told: bool,
    /// How many connections came up and were given up without an answer.
    known_stalls: u32,
    trial_stalls: u32,
    /// The earlier addresses are called from the first call on.
    everywhere: bool,
}

impl Calls {
    /// For a profile that was just opened.
    pub(crate) fn new(cfg: &ProfileConfig) -> Calls {
        Calls {
            last_was_trial: cfg.trial_called,
            ..Calls::default()
        }
    }

    /// For a command that is over soon: there may be no second call.
    pub(crate) fn everywhere(&mut self) {
        self.everywhere = true;
    }

    /// Who is to be called now. The same again until that call is over.
    /// `only_known`: this is the only call, so it goes where the server is
    /// known to be.
    pub(crate) fn next(&mut self, cfg: &ProfileConfig, tick: u64, only_known: bool) -> Turn {
        if self.out.is_some_and(|(_, since)| tick >= since + LOST) {
            self.over();
        }
        if let Some((turn, _)) = self.out {
            return turn;
        }
        let turn = if cfg.on_trial.is_some() && !self.last_was_trial && !only_known {
            Turn::Trial(self.trial)
        } else {
            // (With a place on trial every other call is lost already.)
            let all = self.everywhere || cfg.on_trial.is_some();
            Turn::Known(self.known, all || self.known > 0)
        };
        self.out = Some((turn, tick));
        turn
    }

    /// The call under way is over, if there is one, and led to nothing.
    pub(crate) fn over(&mut self) {
        let Some((turn, _)) = self.out.take() else {
            return;
        };
        self.last_was_trial = matches!(turn, Turn::Trial(_));
        match turn {
            Turn::Known(n, _) => self.known = n.wrapping_add(1),
            Turn::Trial(n) => self.trial = n.wrapping_add(1),
        }
    }

    /// How long the connection of this call may be up without an answer.
    pub(crate) fn patience(&self) -> u64 {
        let stalls = match self.out {
            Some((Turn::Trial(_), _)) => self.trial_stalls,
            _ => self.known_stalls,
        };
        ANSWER << stalls.min(MOST_DOUBLED)
    }

    /// This connection is given up because no answer came.
    pub(crate) fn stalled(&mut self) {
        let stalls = match self.out {
            Some((Turn::Trial(_), _)) => &mut self.trial_stalls,
            _ => &mut self.known_stalls,
        };
        *stalls = stalls.saturating_add(1);
    }

    /// The server said where it is ([`ProfileConfig::server_is_at`]).
    pub(crate) fn told(&mut self) {
        self.told = true;
    }

    /// The connection, or the call for one, has ended.
    pub(crate) fn gone(&mut self) {
        if std::mem::take(&mut self.told) {
            *self = Calls {
                everywhere: self.everywhere,
                ..Calls::default()
            };
        } else {
            self.over();
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use crate::profile::{ProfileKind, ServerInfo};

    fn at(n: u8) -> Place {
        Place {
            relays: vec![format!("http://192.168.1.{n}:20001")],
            direct: vec![format!("192.168.1.{n}:20002")],
        }
    }

    fn member(at: Place) -> ProfileConfig {
        let text = serde_json::json!({
            "version": crate::profile::VERSION, "kind": ProfileKind::Member,
            "community": "", "community_name": "pack", "identity": "", "next_seq": 1,
            "device_name": "laptop",
            "server": ServerInfo {
                endpoint: "07".repeat(32), relays: at.relays, direct: at.direct,
                statement_key: String::new(),
            },
        });
        // As a profile from before there were other places.
        serde_json::from_value(text).unwrap()
    }

    fn tried(c: &ProfileConfig, turn: Turn) -> (String, Vec<String>) {
        let d = c.dial(turn).unwrap();
        assert_eq!(d.peer, PeerId([7; 32]), "always the same key");
        let a = DialAddr::decode(&d.addr).unwrap();
        let direct = a.direct.iter().map(|a| a.to_string()).collect();
        (a.relay.unwrap(), direct)
    }

    fn only(p: &Place) -> (String, Vec<String>) {
        (p.relays[0].clone(), p.direct.clone())
    }

    #[test]
    fn a_new_address_is_tried_first_and_the_old_ones_after_it() {
        let mut c = member(at(1));
        assert_eq!(
            c.server_is_at(at(1)),
            Some(true),
            "now it is the server's own word"
        );
        assert_eq!(
            c.server_is_at(at(1)),
            Some(false),
            "nothing new to write down"
        );
        assert_eq!(c.server_is_at(at(2)), Some(true));
        assert_eq!(tried(&c, Turn::Known(0, false)), only(&at(2)));
        let (relay, direct) = tried(&c, Turn::Known(1, true));
        assert_eq!(relay, at(1).relays[0]);
        assert_eq!(direct, [at(2).direct, at(1).direct].concat());
        // Back to where it was: no copy is kept of the current one.
        assert_eq!(c.server_is_at(at(1)), Some(true));
        assert_eq!(c.earlier, [at(2)]);
    }

    #[test]
    fn only_a_few_earlier_addresses_are_kept() {
        let mut c = member(at(1));
        for n in 1..=9 {
            c.server_is_at(at(n));
        }
        assert_eq!(c.earlier, [at(8), at(7), at(6)]);
    }

    /// What is told halfway (the router hasn't answered yet) pushes out
    /// nothing that is worth more.
    #[test]
    fn a_part_of_the_new_place_isnt_kept_as_an_earlier_one() {
        let with = |public: u8| {
            let (mut p, home) = (at(public), at(1));
            p.relays.extend(home.relays);
            p.direct.extend(home.direct);
            p
        };
        let mut c = member(with(50));
        c.server_is_at(with(50));
        c.server_is_at(at(1));
        c.server_is_at(with(51));
        assert_eq!(c.earlier, [with(50)]);
    }

    /// Somebody who is connected at an earlier address read "This computer is
    /// offline", because there is no way from there to the newest one.
    #[test]
    fn an_earlier_address_is_a_way_to_the_server_too() {
        let mut c = member(at(1));
        c.server_is_at(at(1));
        c.server_is_at(at(2));
        c.try_place(at(3));
        for n in 1..=3 {
            let to: SocketAddr = at(n).direct[0].parse().unwrap();
            assert!(c.all_addrs().contains(&to), "{n}");
        }
    }

    /// Anybody can write a link.
    #[test]
    fn a_false_link_replaces_nothing_and_is_gone_once_the_server_says_more() {
        let mut c = member(at(1));
        c.server_is_at(at(1));
        let good = c.clone();
        assert!(c.try_place(at(66)));
        assert_eq!(c.server, good.server);
        let mut calls = Calls::new(&c);
        for n in 0..3 {
            let turn = calls.next(&c, 0, false);
            assert_eq!(turn, Turn::Trial(n));
            assert_eq!(tried(&c, turn), only(&at(66)));
            calls.over();
            let turn = calls.next(&c, 0, false);
            assert_eq!(
                turn,
                Turn::Known(n, true),
                "the known ones have every other turn"
            );
            assert_eq!(calls.next(&c, 1, false), turn, "until it is over");
            calls.over();
        }
        assert_eq!(c.server_is_at(at(1)), Some(true), "to be saved");
        assert_eq!(c, good);
        // A link that leads to the server: its word counts, not the link's.
        c.try_place(at(2));
        c.server_is_at(at(3));
        assert_eq!((c.current(), c.earlier), (at(3), vec![at(1)]));
    }

    #[test]
    fn the_hosts_own_app_stays_on_its_own_computer() {
        let here = Place {
            relays: vec!["http://127.0.0.1:20001".into()],
            direct: vec!["127.0.0.1:20002".into()],
        };
        let mut c = member(here.clone());
        assert_eq!(c.server_is_at(at(5)), None);
        assert!(!c.try_place(at(5)));
        assert_eq!(c.current(), here);
        // And nobody else is sent to their own computer.
        let mut c = member(at(1));
        assert_eq!(c.server_is_at(here), None);
        assert_eq!(c.server_is_at(Place::default()), None);
        assert_eq!(c.current(), at(1));
    }
}
