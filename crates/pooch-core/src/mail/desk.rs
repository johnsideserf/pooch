//! The server's side of the mailbox: who may hand over what, what goes out
//! to whom, and what is only ever in memory. What is on disk is in
//! [`super::shelf`].
//!
//! **Who pays:** whoever hands an envelope over, whatever is in it. A point
//! for every 2 KiB; a person has 10,000 and gets one back every second, one
//! device half of that. That is as much as they may write elsewhere.
//!
//! **A mailbox that somebody fills:** at most 20,000 slots of 2 KiB for one
//! device. From half of that on, each person can add only 200 more until it
//! has been emptied. For this the server counts, in memory, who added how
//! many to such a mailbox. In ordinary use it never does.
//!
//! **Copies for one's own devices** stay in memory, up to 4 MiB per person
//! and 64 MiB in all. What doesn't fit waits in the app that sent it.
//!
//! Nothing here makes a [`crate::host::HostEvent`]: whatever is printed on
//! the server's console must not say that somebody wrote a direct message.

use std::collections::{BTreeMap, VecDeque};
use std::path::Path;

use pooch_crypto::{PublicKey, hash_blake3};
use pooch_transport::PeerId;
use pooch_wire::{EntryId, IdentityId};

use super::shelf::{DATA, Shelf};
use super::{EnvelopeId, MAX_AT, MAX_IDS, MailMsg, NotTaken};
use crate::error::CoreError;

/// Ticks until a person gets a point back.
const POINT_EVERY: u64 = 20;
/// Envelopes under way to one device. More follow as it confirms them.
const WINDOW: usize = 16;
/// Ticks after which something unconfirmed is sent again.
const AGAIN: u64 = 100;
/// Ticks between two looks for what waited too long (an hour).
const SWEEP: u64 = 72_000;

/// Limits of the mailbox (tests make them smaller).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MailLimits {
    /// Points a person can use up at once; a device half of them.
    pub points: u64,
    /// Slots of 2 KiB in one mailbox.
    pub slots: usize,
    /// Slots each person can add to one that is half full.
    pub each: usize,
    /// Bytes of copies for a person's own devices.
    pub copies: usize,
    /// The same for everybody together.
    pub all_copies: usize,
}

impl Default for MailLimits {
    fn default() -> Self {
        MailLimits {
            points: 10_000,
            slots: 20_000,
            each: 200,
            copies: 4 << 20,
            all_copies: 64 << 20,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Payer {
    Person(IdentityId),
    Device(PublicKey),
}

/// A copy for another device of the same person.
struct Kept {
    id: EnvelopeId,
    envelope: Vec<u8>,
    from: PublicKey,
    /// See [`Shelf::get`].
    at: Option<Vec<EntryId>>,
}

struct Listener {
    device: PublicKey,
    /// What is under way, and since when.
    sent: BTreeMap<EnvelopeId, u64>,
    missed_at: Option<u64>,
}

/// A signed-in session.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Who {
    pub(crate) peer: PeerId,
    pub(crate) identity: IdentityId,
    pub(crate) device: PublicKey,
}

/// The mailbox of a server.
pub(crate) struct Desk {
    shelf: Shelf,
    pub(crate) limits: MailLimits,
    /// Every device that may have mail, and whose it is.
    people: BTreeMap<PublicKey, IdentityId>,
    heads: Vec<EntryId>,
    /// Until when each has used up their points.
    used: BTreeMap<Payer, u64>,
    /// Slots each person added to a mailbox that is half full.
    brought: BTreeMap<(PublicKey, IdentityId), usize>,
    copies: BTreeMap<PublicKey, Vec<Kept>>,
    fetched: BTreeMap<PublicKey, Vec<EnvelopeId>>,
    here: BTreeMap<PeerId, Listener>,
    out: VecDeque<(PeerId, MailMsg)>,
    tick: u64,
    swept: Option<u64>,
}

/// Says nothing about who has mail.
impl std::fmt::Debug for Desk {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Desk").finish_non_exhaustive()
    }
}

impl Desk {
    pub(crate) fn open(dir: &Path) -> Result<Desk, CoreError> {
        Ok(Desk {
            shelf: Shelf::open(dir)?,
            limits: MailLimits::default(),
            people: BTreeMap::new(),
            heads: Vec::new(),
            used: BTreeMap::new(),
            brought: BTreeMap::new(),
            copies: BTreeMap::new(),
            fetched: BTreeMap::new(),
            here: BTreeMap::new(),
            out: VecDeque::new(),
            tick: 0,
            swept: None,
        })
    }

    /// The heads of the membership log that what waits was taken at.
    pub(crate) fn was_at(&self) -> Option<&[EntryId]> {
        self.shelf.was_at()
    }

    /// Something in the membership log changed: these are the devices now,
    /// and `before` those at [`Desk::was_at`].
    pub(crate) fn community_is(
        &mut self,
        heads: Vec<EntryId>,
        before: &BTreeMap<PublicKey, IdentityId>,
        now: BTreeMap<PublicKey, IdentityId>,
    ) -> Result<(), CoreError> {
        let lost = before.iter().any(|(d, who)| now.get(d) != Some(who));
        if lost {
            let was = self.shelf.was_at().unwrap_or_default().to_vec();
            for c in self.copies.values_mut().flatten() {
                c.at.get_or_insert_with(|| was.clone());
            }
        }
        self.shelf.now_at(&heads, lost)?;
        self.shelf.only(|d| now.contains_key(d))?;
        self.copies.retain(|d, _| now.contains_key(d));
        self.fetched.retain(|d, _| now.contains_key(d));
        self.here.retain(|_, l| now.contains_key(&l.device));
        self.people = now;
        self.heads = heads;
        Ok(())
    }

    pub(crate) fn gone(&mut self, peer: &PeerId) {
        self.here.remove(peer);
    }

    fn used_up(&self, who: &Payer) -> bool {
        let most = self.tick + self.limits.points * POINT_EVERY;
        self.used.get(who).is_some_and(|until| *until >= most)
    }

    fn pay(&mut self, from: &Who, points: u64) {
        let each = [
            (Payer::Person(from.identity), 1),
            (Payer::Device(from.device), 2),
        ];
        for (who, times) in each {
            let until = self.used.entry(who).or_insert(0);
            *until = (*until).max(self.tick) + times * points * POINT_EVERY;
        }
    }

    /// A frame from somebody who is signed in. `today` counts days.
    pub(crate) fn handle(&mut self, from: Who, msg: MailMsg, today: u32) -> Result<(), CoreError> {
        match msg {
            MailMsg::Collect => {
                let runs = self.shelf.runs();
                let l = Listener {
                    device: from.device,
                    sent: BTreeMap::new(),
                    missed_at: None,
                };
                self.here.insert(from.peer, l);
                self.out.push_back((from.peer, MailMsg::Hello { runs }));
                self.tell_fetched(&from.device);
                self.send_waiting(&from.device)?;
            }
            MailMsg::Drop { to, envelope } => {
                let id = hash_blake3(&envelope);
                let answer = match self.take(&from, to, id, envelope, today)? {
                    Ok(n) => {
                        let run = self.shelf.run();
                        MailMsg::Dropped { id, run, n }
                    }
                    Err(why) => MailMsg::NotTaken { id, why },
                };
                self.out.push_back((from.peer, answer));
                self.send_waiting(&to)?;
            }
            MailMsg::Got { ids } => self.got(&from, &ids)?,
            MailMsg::GotMissed { tally, count } => {
                self.shelf.told_missed(&from.device, &tally, count)?;
                if let Some(l) = self.here.get_mut(&from.peer) {
                    l.missed_at = None;
                }
            }
            _ => {} // not for a server
        }
        Ok(())
    }

    fn take(
        &mut self,
        from: &Who,
        to: PublicKey,
        id: EnvelopeId,
        envelope: Vec<u8>,
        today: u32,
    ) -> Result<Result<u64, NotTaken>, CoreError> {
        let payers = [Payer::Person(from.identity), Payer::Device(from.device)];
        if payers.iter().any(|p| self.used_up(p)) {
            return Ok(Err(NotTaken::Slow));
        }
        let slots = envelope.len().div_ceil(DATA);
        self.pay(from, slots as u64);
        let Some(whose) = self.people.get(&to).copied() else {
            return Ok(Err(NotTaken::Gone));
        };
        if whose == from.identity {
            return Ok(self.keep_copy(from, to, id, envelope).map(|()| 0));
        }
        let used = self.shelf.used_by(&to);
        if used + slots > self.limits.slots {
            return Ok(Err(NotTaken::Full));
        }
        if used + slots > self.limits.slots / 2 {
            let n = self.brought.entry((to, from.identity)).or_default();
            if *n + slots > self.limits.each {
                return Ok(Err(NotTaken::Full));
            }
            *n += slots;
        }
        self.shelf.put(to, id, &envelope, today).map(Ok)
    }

    fn keep_copy(
        &mut self,
        from: &Who,
        to: PublicKey,
        id: EnvelopeId,
        envelope: Vec<u8>,
    ) -> Result<(), NotTaken> {
        let bytes = |c: &Vec<Kept>| c.iter().map(|c| c.envelope.len()).sum::<usize>();
        let theirs = self
            .copies
            .iter()
            .filter(|(d, _)| self.people.get(d) == Some(&from.identity));
        let theirs: usize = theirs.map(|(_, c)| bytes(c)).sum();
        let all: usize = self.copies.values().map(bytes).sum();
        if theirs + envelope.len() > self.limits.copies
            || all + envelope.len() > self.limits.all_copies
        {
            return Err(NotTaken::Full);
        }
        let copies = self.copies.entry(to).or_default();
        if copies.iter().all(|c| c.id != id) {
            copies.push(Kept {
                id,
                envelope,
                from: from.device,
                at: None,
            });
        }
        Ok(())
    }

    fn got(&mut self, from: &Who, ids: &[EnvelopeId]) -> Result<(), CoreError> {
        for id in ids {
            if self.shelf.remove(&from.device, id)? {
                continue;
            }
            let Some(copies) = self.copies.get_mut(&from.device) else {
                continue;
            };
            if let Some(n) = copies.iter().position(|c| c.id == *id) {
                let c = copies.remove(n);
                self.fetched.entry(c.from).or_default().push(c.id);
                self.tell_fetched(&c.from);
            }
        }
        if let Some(l) = self.here.get_mut(&from.peer) {
            l.sent.retain(|id, _| !ids.contains(id));
        }
        if self.shelf.used_by(&from.device) == 0 {
            self.brought.retain(|(to, _), _| *to != from.device);
        }
        self.send_waiting(&from.device)
    }

    /// Tells a device which of its copies were fetched, if it is here.
    fn tell_fetched(&mut self, device: &PublicKey) {
        let peer = self.here.iter().find(|(_, l)| l.device == *device);
        if let Some(peer) = peer.map(|(p, _)| *p)
            && let Some(ids) = self.fetched.remove(device)
        {
            for ids in ids.chunks(MAX_IDS) {
                let ids = ids.to_vec();
                self.out.push_back((peer, MailMsg::Fetched { ids }));
            }
        }
    }

    /// Sends `device` what waits for it, as far as there is room.
    fn send_waiting(&mut self, device: &PublicKey) -> Result<(), CoreError> {
        let tick = self.tick;
        let due = |at: Option<&u64>| at.is_none_or(|t| tick >= t + AGAIN);
        let here: Vec<PeerId> = self
            .here
            .iter()
            .filter(|(_, l)| l.device == *device)
            .map(|(p, _)| *p)
            .collect();
        for peer in here {
            let Some(l) = self.here.get_mut(&peer) else {
                continue;
            };
            if let Some((tally, count)) = self.shelf.missed(device)
                && due(l.missed_at.as_ref())
            {
                l.missed_at = Some(tick);
                let m = MailMsg::Missed { tally, count };
                self.out.push_back((peer, m));
            }
            if self.heads.len() > MAX_AT {
                continue; // until they are tied together
            }
            let copies = self.copies.get(device).into_iter().flatten();
            let all = self.shelf.waits(device).copied();
            let mut next = Vec::new();
            for id in all.chain(copies.map(|c| c.id)) {
                match l.sent.get(&id) {
                    None if l.sent.len() + next.len() < WINDOW => next.push(id),
                    Some(t) if tick >= t + AGAIN => next.push(id),
                    _ => {}
                }
            }
            for id in next {
                l.sent.insert(id, tick);
                let copies = self.copies.get(device).into_iter().flatten();
                let (envelope, at) = match copies.into_iter().find(|c| c.id == id) {
                    Some(c) => (c.envelope.clone(), c.at.clone()),
                    None => match self.shelf.get(device, &id)? {
                        Some(e) => e,
                        None => continue,
                    },
                };
                let at = at.unwrap_or_else(|| self.heads.clone());
                let mail = MailMsg::Mail { id, at, envelope };
                self.out.push_back((peer, mail));
            }
        }
        Ok(())
    }

    /// Once per tick.
    pub(crate) fn tick(&mut self, today: u32) -> Result<(), CoreError> {
        self.tick += 1;
        if self.swept.is_none_or(|t| self.tick >= t + SWEEP) {
            self.swept = Some(self.tick);
            self.shelf.sweep(today)?;
            let tick = self.tick;
            self.used.retain(|_, until| *until > tick);
        }
        if self.tick.is_multiple_of(AGAIN) {
            let here: Vec<PublicKey> = self.here.values().map(|l| l.device).collect();
            for d in here {
                self.send_waiting(&d)?;
            }
        }
        Ok(())
    }

    /// Whether something isn't on the disk for certain.
    #[cfg(test)]
    pub(crate) fn unsaved(&self) -> bool {
        self.shelf.unsaved()
    }

    /// What to send. Everything that it confirms is on the disk by then.
    pub(crate) fn drain(&mut self) -> Result<Vec<(PeerId, MailMsg)>, CoreError> {
        self.shelf.sync()?;
        Ok(self.out.drain(..).collect())
    }
}
