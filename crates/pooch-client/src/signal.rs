//! What the connection is called, and when that changes.
//!
//! The core knows whether it is signed in. A person wants to know more:
//! is it still trying, is this computer offline, or doesn't the host
//! answer? That much can be told from here, without asking anybody:
//!
//! - **Trying.** For the first [`GRACE`] of an outage it is "connecting".
//!   After that it is "offline" until it is connected again, however many
//!   dials fail meanwhile, so that the words don't flicker.
//! - **No network.** The system's routing table says whether there is any
//!   way out at all ([`pooch_core::reach::has_route`]; nothing is sent).
//!   With a way out and no answer, whose fault it is can't be known: a
//!   router whose internet is down looks the same as a host that is off.

use std::time::{Duration, Instant};

use pooch_core::member::AuthState;

use crate::convert::connection;
use crate::types::ConnectionStatus;

/// How long an outage counts as "still connecting".
pub(crate) const GRACE: Duration = Duration::from_secs(5);
/// Between looks at the routes. A change counts when two looks agree.
pub(crate) const LOOK_EVERY: Duration = Duration::from_secs(2);

/// See the module's words.
#[derive(Debug)]
pub(crate) struct Signal {
    /// Not signed in since.
    down_since: Option<Instant>,
    no_network: bool,
    /// The last look said otherwise.
    doubt: bool,
    next_look: Instant,
    told: Option<ConnectionStatus>,
}

/// What [`Signal::look`] found.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Seen {
    /// What to tell the app, if that changed.
    pub(crate) status: Option<ConnectionStatus>,
    /// The network came back: worth a try at once.
    pub(crate) back: bool,
}

impl Signal {
    pub(crate) fn new(now: Instant) -> Signal {
        Signal {
            down_since: Some(now),
            no_network: false,
            doubt: false,
            next_look: now,
            told: None,
        }
    }

    /// The connection in the app's terms.
    pub(crate) fn status(
        &self,
        auth: &AuthState,
        working_offline: bool,
        now: Instant,
    ) -> ConnectionStatus {
        let plain = connection(auth, working_offline);
        let trying = self.down_since.is_none_or(|t| now < t + GRACE);
        match plain {
            // Also while the core hasn't noticed yet, which takes it up to
            // half a minute.
            ConnectionStatus::Online | ConnectionStatus::Connecting if self.no_network => {
                ConnectionStatus::Offline { no_network: true }
            }
            ConnectionStatus::Offline { .. } if self.no_network => {
                ConnectionStatus::Offline { no_network: true }
            }
            ConnectionStatus::Offline { .. } | ConnectionStatus::Connecting if trying => {
                ConnectionStatus::Connecting
            }
            ConnectionStatus::Connecting => ConnectionStatus::Offline { no_network: false },
            other => other,
        }
    }

    /// Looks again. `has_route` is asked every [`LOOK_EVERY`].
    pub(crate) fn look(
        &mut self,
        auth: &AuthState,
        working_offline: bool,
        now: Instant,
        has_route: impl FnOnce() -> bool,
    ) -> Seen {
        match (auth, self.down_since) {
            (AuthState::Ready, _) => self.down_since = None,
            (_, None) => self.down_since = Some(now),
            _ => {}
        }
        let mut back = false;
        if now >= self.next_look {
            self.next_look = now + LOOK_EVERY;
            let differs = has_route() == self.no_network;
            if differs && self.doubt {
                self.no_network = !self.no_network;
                back = !self.no_network;
            }
            self.doubt = differs && !self.doubt;
        }
        if back && self.down_since.is_some() {
            // The first try with a network.
            self.down_since = Some(now);
        }
        let status = self.status(auth, working_offline, now);
        let changed = self.told.as_ref() != Some(&status);
        if changed {
            self.told = Some(status.clone());
        }
        Seen {
            status: changed.then_some(status),
            back,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NO_ANSWER: ConnectionStatus = ConnectionStatus::Offline { no_network: false };
    const NO_NETWORK: ConnectionStatus = ConnectionStatus::Offline { no_network: true };

    /// Looks ten times a second for `secs`; returns what was told, when.
    struct Run {
        s: Signal,
        now: Instant,
    }

    impl Run {
        fn new() -> Run {
            let now = Instant::now();
            Run {
                s: Signal::new(now),
                now,
            }
        }

        fn go(
            &mut self,
            secs: u64,
            auth: impl Fn(u64) -> AuthState,
            route: impl Fn(u64) -> bool,
        ) -> Vec<(u64, ConnectionStatus)> {
            let mut told = Vec::new();
            for i in 0..secs * 10 {
                let seen = self.s.look(&auth(i), false, self.now, || route(i));
                told.extend(seen.status.map(|s| (i / 10, s)));
                self.now += Duration::from_millis(100);
            }
            told
        }
    }

    #[test]
    fn a_host_that_does_not_answer_is_said_once_and_does_not_flicker() {
        let mut r = Run::new();
        // Every dial that starts and fails goes through "authenticating".
        let flapping = |i: u64| match i % 7 {
            0 => AuthState::Authenticating,
            _ => AuthState::Offline,
        };
        assert_eq!(
            r.go(60, flapping, |_| true),
            vec![(0, ConnectionStatus::Connecting), (5, NO_ANSWER)]
        );
        assert_eq!(
            r.go(1, |_| AuthState::Ready, |_| true),
            vec![(0, ConnectionStatus::Online)]
        );
    }

    #[test]
    fn a_computer_without_a_network_is_told_apart_and_back_again() {
        let mut r = Run::new();
        r.go(3, |_| AuthState::Ready, |_| true);
        // The core still believes in the connection.
        let told = r.go(10, |_| AuthState::Ready, |_| false);
        assert_eq!(told.len(), 1, "{told:?}");
        assert_eq!(told[0].1, NO_NETWORK);
        assert!(told[0].0 <= 4, "within a few seconds: {told:?}");
        assert_eq!(r.go(30, |_| AuthState::Offline, |_| false), vec![]);
        // The network is back, and the host isn't there.
        let told = r.go(20, |_| AuthState::Offline, |_| true);
        let what: Vec<_> = told.iter().map(|(_, s)| s.clone()).collect();
        assert_eq!(what, vec![ConnectionStatus::Connecting, NO_ANSWER]);
        assert!(told[0].0 <= 4, "{told:?}");
    }

    #[test]
    fn one_odd_look_at_the_routes_changes_nothing() {
        let mut r = Run::new();
        r.go(1, |_| AuthState::Ready, |_| true);
        // Every other look says there is no network.
        let odd = std::cell::Cell::new(false);
        let route = |_| {
            odd.set(!odd.get());
            odd.get()
        };
        assert_eq!(r.go(30, |_| AuthState::Ready, route), vec![]);
    }

    #[test]
    fn being_removed_or_working_offline_is_neither() {
        let now = Instant::now();
        let mut s = Signal::new(now);
        s.no_network = true;
        assert_eq!(
            s.status(&AuthState::Offline, true, now),
            ConnectionStatus::WorkingOffline
        );
        let out = AuthState::Refused {
            code: pooch_core::control::Ended::Removed.code().into(),
            message: "You were removed.".into(),
        };
        assert!(matches!(
            s.status(&out, false, now),
            ConnectionStatus::Ended { .. }
        ));
    }

    /// Spike 17: the server's two new refusals are said as what they are,
    /// also after a long outage and whatever the routes say.
    #[test]
    fn a_used_code_and_an_old_app_are_no_connection_trouble() {
        let refused = |code: &str, message: &str| AuthState::Refused {
            code: code.into(),
            message: message.into(),
        };
        let how = pooch_core::control::Ended::Recovered;
        let recovered = refused(how.code(), how.words());
        let old = refused(pooch_core::host::APP_TOO_OLD, "Update Pooch.");
        for route in [true, false] {
            let mut r = Run::new();
            let told = r.go(20, |_| recovered.clone(), |_| route);
            let [(0, ConnectionStatus::Ended { message, .. })] = &told[..] else {
                panic!("{told:?}");
            };
            assert!(message.contains("recovery code was used"), "{message}");
            let mut r = Run::new();
            let told = r.go(20, |_| old.clone(), |_| route);
            let message = "Update Pooch.".into();
            assert_eq!(told, vec![(0, ConnectionStatus::Refused { message })]);
        }
        let w = crate::convert::turned_away(pooch_core::host::APP_TOO_OLD, "Update Pooch.");
        assert_eq!(w.message, "Update Pooch.");
        assert_eq!(w.action_kind, crate::ActionKind::None, "not the owner's");
        assert!(w.action.unwrap().contains("Install the newest Pooch"));
        let w = crate::convert::turned_away("device.unknown", "Who?");
        assert_eq!(w.action_kind, crate::ActionKind::AskOwner);
    }
}
