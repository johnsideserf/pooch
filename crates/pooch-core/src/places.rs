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
//!   beside the known places, never instead of them, and it is gone as soon
//!   as the server has answered anywhere: then the server says where it is.
//!
//! The server's key ([`ServerInfo::endpoint`](crate::profile::ServerInfo))
//! never changes here, and every connection proves it. Whoever is at a wrong
//! address can't pose as the server; what they can learn is in the threat
//! model (§6.17a).

use std::net::SocketAddr;

use pooch_invite::IrohDial;
use pooch_transport::{DialInfo, PeerId};
use pooch_transport_iroh::DialAddr;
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
        Place {
            relays: dial.relays.clone(),
            direct: dial.direct.iter().map(|a| a.to_string()).collect(),
        }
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

    /// The server said where it can be reached. True if that is news.
    pub(crate) fn server_is_at(&mut self, place: Place) -> bool {
        let now = self.current();
        if place.is_empty() || place.is_here() || now.is_here() {
            return false;
        }
        if place == now {
            return !std::mem::replace(&mut self.server_said, true);
        }
        self.earlier.retain(|p| *p != place);
        // What only a link said isn't worth keeping.
        if self.server_said {
            self.earlier.insert(0, now);
            self.earlier.truncate(MOST_EARLIER);
        }
        self.go_to(place);
        self.server_said = true;
        true
    }

    /// Puts a link's addresses on trial. False if there is nothing to try.
    pub(crate) fn try_place(&mut self, place: Place) -> bool {
        if place.is_empty() || self.current().is_here() {
            return false;
        }
        self.on_trial = Some(place);
        true
    }

    /// The server answered, at the `tries`th try: the trial is over. True if
    /// there was one.
    pub(crate) fn trial_ends(&mut self, tries: u32) -> bool {
        let Some(place) = self.on_trial.take() else {
            return false;
        };
        // (It says so itself in a moment.)
        if tries.is_multiple_of(2) && place != self.current() {
            if self.server_said {
                self.earlier.insert(0, self.current());
                self.earlier.truncate(MOST_EARLIER);
            }
            self.go_to(place);
            self.server_said = false;
        }
        true
    }

    /// Whom to call, and where, at the `tries`th try since the server last
    /// answered. First the current place alone: whoever has an earlier
    /// address now needn't hear of us while that works. Then all known ones
    /// together, with another relay each time. A place on trial takes every
    /// other turn, and begins.
    pub(crate) fn dial(&self, tries: u32) -> Result<DialInfo, CoreError> {
        let peer = parse_hex32(&self.server.endpoint)
            .ok_or_else(|| CoreError::corrupt("profile.json", "server endpoint"))?;
        let (relays, direct, turn) = match &self.on_trial {
            Some(p) if tries.is_multiple_of(2) => (
                joined(&p.relays, [].iter()),
                joined(&p.direct, [].iter()),
                tries / 2,
            ),
            trial => {
                let turn = if trial.is_some() { tries / 2 } else { tries };
                let more: &[Place] = if turn == 0 { &[] } else { &self.earlier };
                (
                    joined(&self.server.relays, more.iter().flat_map(|p| &p.relays)),
                    joined(&self.server.direct, more.iter().flat_map(|p| &p.direct)),
                    turn,
                )
            }
        };
        let relay = (!relays.is_empty()).then(|| relays[turn as usize % relays.len()].clone());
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

    fn tried(c: &ProfileConfig, n: u32) -> (String, Vec<String>) {
        let d = c.dial(n).unwrap();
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
        assert!(c.server_is_at(at(1)), "now it is the server's own word");
        assert!(!c.server_is_at(at(1)), "nothing new to write down");
        assert!(c.server_is_at(at(2)));
        assert_eq!(tried(&c, 0), only(&at(2)));
        let (relay, direct) = tried(&c, 1);
        assert_eq!(relay, at(1).relays[0]);
        assert_eq!(direct, [at(2).direct, at(1).direct].concat());
        // Back to where it was: no copy is kept of the current one.
        assert!(c.server_is_at(at(1)));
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

    /// Anybody can write a link.
    #[test]
    fn a_false_link_replaces_nothing_and_is_gone_once_the_server_answers() {
        let mut c = member(at(1));
        c.server_is_at(at(1));
        let good = c.clone();
        assert!(c.try_place(at(66)));
        assert_eq!(c.server, good.server);
        assert_eq!(tried(&c, 0), only(&at(66)));
        for n in [1, 3, 5] {
            assert_eq!(
                tried(&c, n),
                only(&at(1)),
                "the known one has every other turn"
            );
        }
        // It answers where it always was.
        assert!(c.trial_ends(1));
        assert_eq!(c, good);
    }

    #[test]
    fn a_link_that_led_to_the_server_counts_until_the_server_says_more() {
        let mut c = member(at(1));
        c.server_is_at(at(1));
        let mut link = at(2);
        link.direct.push("203.0.113.66:1".into());
        c.try_place(link.clone());
        assert!(c.trial_ends(0));
        assert_eq!(tried(&c, 0), only(&link));
        // What somebody added to the link isn't kept.
        assert!(c.server_is_at(at(2)));
        assert_eq!(c.server.direct, at(2).direct);
        assert_eq!(c.earlier, [at(1)]);
    }

    #[test]
    fn the_hosts_own_app_stays_on_its_own_computer() {
        let here = Place {
            relays: vec!["http://127.0.0.1:20001".into()],
            direct: vec!["127.0.0.1:20002".into()],
        };
        let mut c = member(here.clone());
        assert!(!c.server_is_at(at(5)));
        assert!(!c.try_place(at(5)));
        assert_eq!(c.current(), here);
        // And nobody else is sent to their own computer.
        let mut c = member(at(1));
        assert!(!c.server_is_at(here));
        assert!(!c.server_is_at(Place::default()));
        assert_eq!(c.current(), at(1));
    }
}
