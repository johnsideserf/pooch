//! How long people can make the server's list. It has every thread and DM
//! with something in it, for good, and every loose end in them. Whoever
//! doesn't get it can't write, so nobody may use up what there is room for.
//!
//! **Threads and DMs.** What counts is the first entry in one, and whoever
//! wrote that: one that nobody has written in yet is in no list. There is no
//! fixed number for anybody. Everybody may use a part of what is still free,
//! so the more is used, the less is left for each, and it never runs out: an
//! eighth for one person, half of that for all their agents, and half of
//! everything for all who came in by the same invite link. The first is met
//! by somebody who starts 2,667 in an empty community, the last by 8,000.
//! What people started who were banned takes no more of it, up to a total.
//! Channels don't count: only admins can create them.
//!
//! **Loose ends.** Every log with something in it has one end that costs
//! nobody anything, the oldest. Any other counts for whoever wrote it, until
//! somebody writes on top of it. Nobody can make somebody else's count by
//! writing beside it later. A person may have [`MOST_ENDS`], or an eighth of
//! what is free if that is less, but always [`FEW_ENDS`]: whoever writes at
//! the same moment as somebody else is never held up by what others did.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use pooch_crypto::PublicKey;
use pooch_wire::{EntryId, IdentityId, Kind, LogId, SignedEntry};

use crate::store::ContentLog;
use crate::{CommunityStore, LogRef};

/// What there is room for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LogLimits {
    /// Threads and DMs of everybody who isn't banned.
    pub used: usize,
    /// All of them.
    pub ever: usize,
    /// Loose ends, but for one in each log, of everybody who isn't banned.
    /// Of all people together twice that.
    pub ends: usize,
}

impl Default for LogLimits {
    fn default() -> Self {
        LogLimits {
            used: 24_000,
            ever: 48_000,
            ends: 16_000,
        }
    }
}

/// The most loose ends that a person may have, however much is free. Their
/// agents together have as many of their own.
pub const MOST_ENDS: usize = 200;
/// What everybody may have, however little is free.
pub const FEW_ENDS: usize = 50;

type Signer = (IdentityId, PublicKey);

/// What each device has started and left, kept up to date with every entry.
#[derive(Clone, Debug, Default)]
pub(crate) struct Tally {
    /// Threads and DMs in which it wrote first.
    starts: BTreeMap<Signer, usize>,
    /// Ends that aren't the oldest of their log.
    ends: BTreeMap<Signer, usize>,
    /// The oldest end of each log.
    oldest: HashMap<LogId, EntryId>,
}

fn signer(e: &SignedEntry) -> Signer {
    (e.author_identity(), e.entry().device)
}

fn less(of: &mut BTreeMap<Signer, usize>, who: Signer) {
    if let Some(n) = of.get_mut(&who) {
        *n -= 1;
        if *n == 0 {
            of.remove(&who);
        }
    }
}

impl Tally {
    /// Counts `e`, which was just stored in `log`. `before` are the ends that
    /// were there, sorted.
    pub(crate) fn add(
        &mut self,
        log: &ContentLog,
        before: &[EntryId],
        e: &SignedEntry,
        is_channel: bool,
    ) {
        let (f, id) = (e.entry(), e.id());
        if log.entries.len() == 1 && !is_channel {
            *self.starts.entry(signer(e)).or_default() += 1;
        }
        let mut oldest = self.oldest.get(&f.log).copied();
        let tied: BTreeSet<&EntryId> = f.parents.iter().collect();
        for p in tied {
            if oldest == Some(*p) {
                oldest = None;
            } else if before.binary_search(p).is_ok()
                && let Some(n) = log.graph.idx(p)
            {
                less(&mut self.ends, signer(&log.entries[n]));
            }
        }
        *self.ends.entry(signer(e)).or_default() += 1;
        if oldest.is_none() {
            let ends = log.graph.heads().into_iter();
            let first = ends.filter_map(|h| log.graph.idx(&h)).min();
            let first = first.map_or(e, |n| &log.entries[n]);
            less(&mut self.ends, signer(first));
            oldest = Some(first.id());
        }
        self.oldest.insert(f.log, oldest.unwrap_or(id));
    }
}

/// The threads and DMs that were started, by person.
struct Starts {
    /// How many more there is room for.
    free: usize,
    /// How many of each person, with their agents, who isn't banned.
    of: BTreeMap<IdentityId, usize>,
    /// Those of them that their agents started.
    of_agents: BTreeMap<IdentityId, usize>,
}

impl CommunityStore {
    /// Whether `log` is a thread or DM that nothing is in yet, so that
    /// whoever writes in it starts it. Not if there is no such log here.
    pub fn is_unstarted(&self, log: &LogId) -> bool {
        self.channel_of(log).is_some()
            && !self.content.contains_key(log)
            && !self.was_created_as_one(log)
    }

    /// Whether `log` is a channel, no thread in one, and no DM.
    pub(crate) fn was_created_as_one(&self, log: &LogId) -> bool {
        self.get(log)
            .is_some_and(|e| e.entry().kind == Kind::CHANNEL_CREATE)
    }

    /// Who answers for `who`: an agent's owner, or they themselves.
    fn person(&self, who: &IdentityId) -> IdentityId {
        let view = self.membership();
        let owner = view.identities().agent_of(view.graph(), who);
        owner.unwrap_or(*who)
    }

    /// Whose of these numbers stand for the same as `by`: the ones by an
    /// agent for all agents of its owner, and the ones signed with devices
    /// that aren't the person's any more by themselves. It isn't them who
    /// does that.
    fn same_as<'a>(&'a self, by: Signer) -> impl FnMut(&Signer) -> bool + 'a {
        let me = self.person(&by.0);
        let is_agent = me != by.0;
        let mut devices: BTreeMap<IdentityId, Vec<PublicKey>> = BTreeMap::new();
        let mut is_theirs = move |(who, device): &Signer| {
            let all = devices.entry(*who).or_insert_with(|| {
                let all = self.membership().devices_of(who).into_iter();
                all.map(|(k, _)| k).collect()
            });
            all.contains(device)
        };
        let now = is_theirs(&by);
        move |s| {
            let same = if is_agent {
                s.0 != me && self.person(&s.0) == me
            } else {
                s.0 == me
            };
            same && is_theirs(s) == now
        }
    }

    fn starts(&self, limits: LogLimits) -> Starts {
        let state = self.membership().state();
        let (mut of, mut of_agents) = (BTreeMap::new(), BTreeMap::new());
        let (mut all, mut banned) = (0, 0);
        for ((by, _), n) in &self.tally.starts {
            all += n;
            let who = self.person(by);
            if state.is_banned(&who) || state.is_banned(by) {
                banned += n;
                continue;
            }
            *of.entry(who).or_default() += n;
            if who != *by {
                *of_agents.entry(who).or_default() += n;
            }
        }
        let used = limits.used.saturating_sub(all - banned);
        let free = used.min(limits.ever.saturating_sub(all));
        Starts {
            free,
            of,
            of_agents,
        }
    }

    /// Of these devices, which may start another thread or DM. `with` says of
    /// two people whether they came in by the same link.
    ///
    /// What was signed with devices that aren't the person's any more is
    /// counted by itself. (For everybody together it counts, or a link would
    /// have no limit.)
    pub fn may_start_logs(
        &self,
        who: &[(IdentityId, PublicKey)],
        limits: LogLimits,
        with: impl Fn(&IdentityId, &IdentityId) -> bool,
    ) -> Vec<bool> {
        let s = self.starts(limits);
        let one = |by: &Signer| {
            let me = self.person(&by.0);
            let of = s.of.iter().filter(|(who, _)| **who == me || with(&me, who));
            if 2 * of.map(|(_, n)| n).sum::<usize>() >= s.free {
                return false;
            }
            let mine = s.of.get(&me).copied().unwrap_or(0);
            let agents = s.of_agents.get(&me).copied().unwrap_or(0);
            if 16 * mine < s.free {
                return true; // nearly always
            }
            // Not all of that may be by the devices they have now.
            let count = |by: Signer| {
                let mut same = self.same_as(by);
                let all = self.tally.starts.iter();
                all.filter(|(s, _)| same(s)).map(|(_, n)| n).sum::<usize>()
            };
            if me != by.0 {
                return 16 * count(*by) < s.free && 8 * mine < s.free;
            }
            8 * (count(*by) + agents) < s.free
        };
        who.iter().map(one).collect()
    }

    /// Whether this device may start another thread or DM
    /// ([`CommunityStore::may_start_logs`]).
    pub fn may_start_a_log(
        &self,
        author: &IdentityId,
        device: &PublicKey,
        limits: LogLimits,
        with: impl Fn(&IdentityId, &IdentityId) -> bool,
    ) -> bool {
        self.may_start_logs(&[(*author, *device)], limits, with) == [true]
    }

    /// Who started the most threads and DMs, with their agents, of `who` and
    /// everybody who came in with them, and how many. Nobody who was banned.
    pub fn most_started(
        &self,
        who: &IdentityId,
        with: impl Fn(&IdentityId, &IdentityId) -> bool,
    ) -> Vec<(IdentityId, usize)> {
        let me = self.person(who);
        let of = self.starts(LogLimits::default()).of.into_iter();
        let mut all: Vec<_> = of.filter(|(w, _)| *w == me || with(&me, w)).collect();
        all.sort_by_key(|(w, n)| (std::cmp::Reverse(*n), *w));
        all
    }

    /// Whether `e`, which isn't here yet, may leave a loose end: it does if
    /// its log has an end that it doesn't cite.
    pub fn may_leave_an_end(&self, e: &SignedEntry, limits: LogLimits) -> bool {
        let f = e.entry();
        let Some(log) = self.content.get(&f.log) else {
            return true;
        };
        let ends = log.graph.heads();
        if ends.iter().all(|h| f.parents.contains(h)) {
            return true; // nearly always
        }
        let mut same = self.same_as(signer(e));
        let all = self.tally.ends.iter();
        let mine: usize = all.filter(|(s, _)| same(s)).map(|(_, n)| n).sum();
        let oldest = self.tally.oldest.get(&f.log);
        let tied: BTreeSet<&EntryId> = f.parents.iter().collect();
        let tied = tied
            .into_iter()
            .filter(|p| oldest != Some(*p) && ends.binary_search(p).is_ok());
        let tied = tied.filter_map(|p| log.graph.idx(p));
        let mine = mine - tied.filter(|n| same(&signer(&log.entries[*n]))).count();
        if mine < FEW_ENDS {
            return true; // whatever others did
        }
        if mine >= MOST_ENDS {
            return false;
        }
        let state = self.membership().state();
        let (mut all, mut banned) = (0, 0);
        for ((by, _), n) in &self.tally.ends {
            all += n;
            if state.is_banned(by) || state.is_banned(&self.person(by)) {
                banned += n;
            }
        }
        let used = limits.ends.saturating_sub(all - banned);
        8 * mine < used.min((2 * limits.ends).saturating_sub(all))
    }

    /// The same numbers worked out from all logs, for tests.
    #[doc(hidden)]
    pub fn check_tally(&self) {
        let (mut starts, mut ends) = (BTreeMap::new(), BTreeMap::new());
        for (id, l) in &self.content {
            if !matches!(l.log, LogRef::Keys(_)) && !self.was_created_as_one(id) {
                *starts.entry(signer(&l.entries[0])).or_default() += 1;
            }
            let heads = l.graph.heads().into_iter();
            let mut heads: Vec<usize> = heads.filter_map(|h| l.graph.idx(&h)).collect();
            heads.sort_unstable();
            for n in &heads[1..] {
                *ends.entry(signer(&l.entries[*n])).or_default() += 1;
            }
        }
        assert_eq!((&starts, &ends), (&self.tally.starts, &self.tally.ends));
    }
}
