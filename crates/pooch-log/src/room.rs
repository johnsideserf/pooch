//! How many logs people may start. Each one with something in it is in every
//! list of the server's from then on, for good, so nobody may use up what
//! there is room for.
//!
//! What counts is the first entry in a log, and whoever wrote that: a DM or a
//! thread that nobody has written in yet is in no list.
//!
//! There is no fixed number for anybody. Everybody may use a part of what is
//! still free, so the more is used, the less is left for each, and it never
//! runs out: an eighth for one person, with their agents, and half for all
//! who came in by the same invite link. The first is met by somebody who
//! starts 2,667 in an empty community, the second by 8,000. The logs of
//! people who were banned take no more of it, up to a total.

use std::collections::BTreeMap;

use pooch_crypto::PublicKey;
use pooch_wire::IdentityId;

use crate::{CommunityStore, LogRef};

/// What there is room for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LogLimits {
    /// Logs of everybody who isn't banned.
    pub used: usize,
    /// All logs. The server's list may have no more than 54,000, or nobody
    /// keeps its statements ([`crate::StatementLimits::longest`]).
    pub ever: usize,
}

impl Default for LogLimits {
    fn default() -> Self {
        LogLimits {
            used: 24_000,
            ever: 48_000,
        }
    }
}

impl CommunityStore {
    /// Whether nothing is in `log` yet, so that whoever writes in it starts
    /// it. Not if there is no such log here.
    pub fn is_unstarted(&self, log: &pooch_wire::LogId) -> bool {
        self.channel_of(log).is_some() && !self.content.contains_key(log)
    }

    /// Whether `author` may start another log with `device`. `with` says of
    /// two people whether they came in by the same link.
    ///
    /// What was signed with devices that aren't the person's any more is
    /// counted by itself: it isn't them who does that. (For everybody
    /// together it counts, or a link would have no limit.)
    pub fn may_start_a_log(
        &self,
        author: &IdentityId,
        device: &PublicKey,
        limits: LogLimits,
        with: impl Fn(&IdentityId, &IdentityId) -> bool,
    ) -> bool {
        let (view, state) = (self.membership(), self.membership().state());
        let person = |who: &IdentityId| {
            let owner = view.identities().agent_of(view.graph(), who);
            owner.unwrap_or(*who)
        };
        let mut devices: BTreeMap<IdentityId, Vec<PublicKey>> = BTreeMap::new();
        let mut is_theirs = |who: &IdentityId, device: &PublicKey| {
            let all = devices.entry(*who).or_insert_with(|| {
                let all = view.devices_of(who).into_iter();
                all.map(|(k, _)| k).collect()
            });
            all.contains(device)
        };
        let (me, now) = (person(author), is_theirs(author, device));
        let (mut all, mut banned, mut mine, mut together) = (0, 0, 0, 0);
        for l in self.content.values() {
            let Some(first) = l.entries.first() else {
                continue;
            };
            if matches!(l.log, LogRef::Keys(_)) {
                continue;
            }
            all += 1;
            let by = first.author_identity();
            let who = person(&by);
            if state.is_banned(&who) || state.is_banned(&by) {
                banned += 1;
                continue;
            }
            if who == me && is_theirs(&by, &first.entry().device) == now {
                mine += 1;
            }
            if who == me || with(&me, &who) {
                together += 1;
            }
        }
        let used = limits.used.saturating_sub(all - banned);
        let free = used.min(limits.ever.saturating_sub(all));
        8 * mine < free && 2 * together < free
    }
}
