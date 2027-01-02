//! The server's side of the mailbox: who may hand over what, what goes out
//! to whom, and what is only ever in memory. What is on disk is in
//! [`super::shelf`].
//!
//! **Who pays:** whoever hands an envelope over, whatever is in it. A point
//! for every 2 KiB that is taken, and one for a no; a person has 10,000 and
//! gets one back every second, one device half of that. That is as much as
//! they may write elsewhere. What is sent to a device a second time is on
//! that device.
//!
//! **No limit depends on what others do,** or whoever reaches one would hear
//! of it. Each member has the same share of the whole, which follows only
//! from how many members there are, and everybody knows that:
//! - *On disk*, 200 MB for all up to 100 members and 2 MB each beyond that,
//!   at most 40 MB for one. A person's devices divide it.
//! - *Copies for one's own devices*, in memory: 64 MiB for all, at most
//!   4 MiB for a device. If a person's share is full, the oldest go of the
//!   device of theirs that has the most, and the app that sent them hands
//!   them over again later.
//!
//! **A mailbox that somebody fills:** from half of it on, each person can add
//! only so many more until it is less again. For this the server counts, in
//! memory, who added how many. In ordinary use it never does. "Half" and "so
//! many" are drawn at random each time a mailbox is empty, or somebody could
//! work out from them how much waits. Somebody who was put out and could come
//! back keeps little.
//!
//! **After a removal** nothing is taken until the server has signed it:
//! whoever it is for may not know of the removal yet and would believe
//! something that was written since. Normally that is a fraction of a
//! second.
//!
//! **What goes out** is put together only when it can be sent
//! ([`Desk::drain`]), and at most [`WINDOW`] envelopes are under way to a
//! device. So nobody can make the server read or remember much with a small
//! frame. One that is never confirmed is sent ever more seldom and holds up
//! nothing.
//!
//! Whoever runs the server hears who hands over far more than anybody
//! writes, when a lot of room is used up, and when the file was damaged.
//! Nothing else: what is printed on the server's console must not say that
//! somebody wrote a private message.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::Path;

use pooch_crypto::{PublicKey, hash_blake3, random_bytes};
use pooch_transport::PeerId;
use pooch_wire::posted::{Tree, Way};
use pooch_wire::{EntryId, Hash, IdentityId};

use super::shelf::{DATA, Shelf};
use super::{EnvelopeId, MAX_IDS, MailMsg, NotTaken, Receipt, SIZES};
use crate::error::CoreError;

/// Ticks until a person gets a point back.
const POINT_EVERY: u64 = 20;
/// Envelopes under way to one device. More follow as it confirms them.
const WINDOW: usize = 16;
/// Ticks after which something unconfirmed is sent again, the first time.
const AGAIN: u64 = 100;
/// After so many tries an envelope doesn't count as under way any more.
const TRIES: u32 = 3;
/// Ticks between two looks for what waited too long (an hour).
const SWEEP: u64 = 72_000;
/// Ticks that have to pass between two days (20 hours).
const DAY: u64 = 20 * SWEEP;
/// Slots that each person can add to a mailbox over half full, at least.
const LEAST_EACH: usize = 28;
/// IDs that are remembered for a device to tell it that they were fetched.
const MAX_FETCHED: usize = 4096;

/// Limits of the mailbox (tests make them smaller).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MailLimits {
    /// Points a person can use up at once; a device half of them.
    pub points: u64,
    /// Slots of 2 KiB in one mailbox.
    pub slots: usize,
    /// Slots each person can add to one that is half full.
    pub each: usize,
    /// Slots in all mailboxes together. Each person has an equal part.
    pub all_slots: usize,
    /// But no less than this.
    pub least: usize,
    /// Slots for somebody who isn't a member any more.
    pub out: usize,
    /// Whether "half" and `each` are drawn at random (tests may want them
    /// exact).
    pub drawn: bool,
    /// Bytes of copies for one device from another of the same person.
    pub copies: usize,
    /// The same for everybody together. Each person has an equal part.
    pub all_copies: usize,
}

impl Default for MailLimits {
    fn default() -> Self {
        MailLimits {
            points: 10_000,
            slots: 20_000,
            each: 200,
            all_slots: 100_000,
            least: 1_000,
            out: 200,
            drawn: true,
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
    way: Option<Way>,
}

struct Listener {
    device: PublicKey,
    /// What waits goes out in an order that this decides, and nobody else.
    order: u64,
    /// It has confirmed something.
    speaks: bool,
    /// What is under way: since when, and how often it was sent.
    sent: BTreeMap<EnvelopeId, (u64, u32)>,
    missed_at: Option<u64>,
    hello_at: u64,
}

/// A signed-in session.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Who {
    pub(crate) peer: PeerId,
    pub(crate) identity: IdentityId,
    pub(crate) device: PublicKey,
}

/// Who there is. Agents and servers have no private mail.
#[derive(Clone, Debug, Default)]
pub(crate) struct People {
    /// The devices of every person who is a member.
    pub(crate) now: BTreeMap<PublicKey, IdentityId>,
    /// The same as the mailbox last knew it. `None` if nobody can tell.
    pub(crate) before: Option<BTreeMap<PublicKey, IdentityId>>,
    /// Devices of people who aren't members, but were, and could be again.
    pub(crate) out: BTreeMap<PublicKey, IdentityId>,
}

/// From how many slots on a mailbox counts as half full, and how many each
/// person can add then.
type Half = (usize, usize);

/// Something between half and one and a half of `n`.
fn about(n: usize) -> Result<usize, CoreError> {
    let r = random_bytes().map_err(|_| CoreError::NoRandomness)?;
    Ok(n / 2 + (u64::from_le_bytes(r) % (n as u64 + 1)) as usize)
}

/// The mailbox of a server.
pub(crate) struct Desk {
    shelf: Shelf,
    pub(crate) limits: MailLimits,
    people: BTreeMap<PublicKey, IdentityId>,
    /// Until when each has used up their points.
    used: BTreeMap<Payer, u64>,
    /// Slots each person added to a mailbox that is half full.
    brought: BTreeMap<(PublicKey, IdentityId), usize>,
    /// What was drawn for each mailbox that isn't empty.
    halves: BTreeMap<PublicKey, Half>,
    /// Who had used up their points, until that was told.
    floods: BTreeSet<IdentityId>,
    /// Somebody was put out, and no statement says so yet.
    unstated: bool,
    copies: BTreeMap<PublicKey, Vec<Kept>>,
    fetched: BTreeMap<PublicKey, Vec<EnvelopeId>>,
    /// Copies that had to go, by the device that has to hear it.
    dropped: BTreeMap<PublicKey, Vec<EnvelopeId>>,
    here: BTreeMap<PeerId, Listener>,
    room: BTreeMap<PeerId, usize>,
    /// For whom there may be something to send.
    due: BTreeSet<PeerId>,
    out: VecDeque<(PeerId, MailMsg)>,
    tick: u64,
    /// It was asked for something that it doesn't know.
    lacks: bool,
    swept: Option<u64>,
    /// When a day last passed, in this run.
    day_at: Option<u64>,
    /// Stops after so many steps of a change (tests).
    #[cfg(test)]
    pub(crate) stop_after: Option<usize>,
}

/// Says nothing about who has mail.
impl std::fmt::Debug for Desk {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Desk").finish_non_exhaustive()
    }
}

/// What waits for `device`. In the order of their hashes somebody could
/// choose junk that goes first. `order` turns that round for each session
/// anew: what came first in one comes last in another.
fn in_order(
    shelf: &Shelf,
    copies: &BTreeMap<PublicKey, Vec<Kept>>,
    device: &PublicKey,
    order: u64,
) -> Vec<EnvelopeId> {
    let turned = |id: &EnvelopeId| {
        let first = id.0.first_chunk().copied().unwrap_or_default();
        u64::from_be_bytes(first) ^ order
    };
    let mut all: Vec<EnvelopeId> = shelf.waits(device).copied().collect();
    all.sort_by_cached_key(turned);
    all.extend(copies.get(device).into_iter().flatten().map(|c| c.id));
    all
}

impl Desk {
    pub(crate) fn open(dir: &Path) -> Result<Desk, CoreError> {
        let shelf = Shelf::open(dir)?;
        Ok(Desk {
            // Until the last statement is known to cover all there is.
            unstated: true,
            shelf,
            limits: MailLimits::default(),
            people: BTreeMap::new(),
            used: BTreeMap::new(),
            brought: BTreeMap::new(),
            halves: BTreeMap::new(),
            floods: BTreeSet::new(),
            copies: BTreeMap::new(),
            fetched: BTreeMap::new(),
            dropped: BTreeMap::new(),
            here: BTreeMap::new(),
            room: BTreeMap::new(),
            due: BTreeSet::new(),
            out: VecDeque::new(),
            tick: 0,
            lacks: false,
            swept: None,
            day_at: None,
            #[cfg(test)]
            stop_after: None,
        })
    }

    /// The heads of the membership log that the mailbox knows. Empty if
    /// there were too many to note.
    pub(crate) fn was_at(&self) -> Option<&[EntryId]> {
        self.shelf.was_at()
    }

    /// What the next statement has to say about it.
    pub(crate) fn root(&self) -> Option<Hash> {
        self.shelf.root()
    }

    /// Whether it waits for a statement, with [`Desk::root`] if there is one.
    pub(crate) fn is_unstated(&self) -> bool {
        self.unstated
    }

    /// A statement with [`Desk::root`] is on the disk. Whatever it covers
    /// besides, no other may carry it: two of them with the same would say
    /// that something waited.
    pub(crate) fn root_is_stated(&mut self) -> Result<(), CoreError> {
        self.shelf.root_is_stated()
    }

    /// The last statement covers all that the mailbox knows of.
    pub(crate) fn all_is_stated(&mut self) {
        self.unstated = false;
    }

    /// Whether the next statement has to wait, because its root isn't ready.
    pub(crate) fn is_building(&self) -> bool {
        self.shelf.is_building()
    }

    /// Those who used up all they may hand over since this was last asked.
    pub(crate) fn take_floods(&mut self) -> BTreeSet<IdentityId> {
        std::mem::take(&mut self.floods)
    }

    /// How much of the room on disk is used, in percent.
    pub(crate) fn used_percent(&self) -> usize {
        let people: BTreeSet<&IdentityId> = self.people.values().collect();
        let all = self.share() * people.len().max(1);
        self.shelf.used() * 100 / all.max(1)
    }

    /// See [`Shelf::damage`].
    pub(crate) fn damage(&self) -> (bool, usize) {
        self.shelf.damage()
    }

    fn members(&self) -> usize {
        let people: BTreeSet<&IdentityId> = self.people.values().collect();
        people.len().max(1)
    }

    /// Slots for the mailboxes of one person together.
    fn share(&self) -> usize {
        let lim = self.limits;
        let part = (lim.all_slots / self.members()).max(lim.least);
        part.min(lim.slots)
    }

    /// The devices of `who`.
    fn devices(&self, who: IdentityId) -> impl Iterator<Item = &PublicKey> {
        let all = self.people.iter();
        all.filter(move |(_, w)| **w == who).map(|(d, _)| d)
    }

    /// Something in the membership log changed. Before anything else is
    /// taken: what waits by now came before that.
    pub(crate) fn community_is(
        &mut self,
        heads: &[EntryId],
        people: People,
    ) -> Result<(), CoreError> {
        let People { now, before, out } = people;
        let lost = before.as_ref().is_none_or(|before| {
            let mut all = before.iter();
            all.any(|(d, who)| now.get(d) != Some(who))
        });
        let copies = self.copies.values().flatten();
        let new: Vec<EnvelopeId> = copies.filter(|c| c.way.is_none()).map(|c| c.id).collect();
        self.unstated |= lost;
        // What was lost is counted first, and the heads are noted last: if
        // the server stops in between, it does all of this again.
        let before = before.unwrap_or_default();
        self.step()?;
        self.close_boxes(&now, &before, &out)?;
        self.step()?;
        let tree = self.shelf.now_at(heads, lost, &new)?;
        self.step()?;
        self.is_built(tree);
        let stays = |d: &PublicKey| now.contains_key(d) || out.contains_key(d);
        self.copies.retain(|d, _| stays(d));
        self.fetched.retain(|d, _| stays(d));
        self.dropped.retain(|d, _| stays(d));
        self.here.retain(|_, l| now.contains_key(&l.device));
        self.people = now;
        Ok(())
    }

    /// A tree is ready: gives the copies in memory their ways.
    fn is_built(&mut self, tree: Option<Tree>) {
        let Some(tree) = tree else {
            return;
        };
        for c in self.copies.values_mut().flatten() {
            c.way = c.way.take().or_else(|| tree.way(&c.id));
        }
    }

    /// Here the server may stop (tests).
    fn step(&mut self) -> Result<(), CoreError> {
        #[cfg(test)]
        if let Some(n) = &mut self.stop_after {
            if *n == 0 {
                return Err(CoreError::NoRandomness);
            }
            *n -= 1;
        }
        Ok(())
    }

    /// Wipes the mailboxes of devices that were removed. If the person has
    /// only devices that weren't there before, as after a recovery, those
    /// hear how much that was. If there are none, they hear it later.
    fn close_boxes(
        &mut self,
        now: &BTreeMap<PublicKey, IdentityId>,
        before: &BTreeMap<PublicKey, IdentityId>,
        out: &BTreeMap<PublicKey, IdentityId>,
    ) -> Result<(), CoreError> {
        let mut theirs: BTreeMap<IdentityId, Vec<PublicKey>> = BTreeMap::new();
        for (d, who) in now {
            theirs.entry(*who).or_default().push(*d);
        }
        for d in self.shelf.boxes() {
            if now.contains_key(&d) {
                continue;
            }
            if let Some(who) = out.get(&d) {
                let theirs = out.values().filter(|w| *w == who).count();
                self.shelf.trim(&d, self.limits.out / theirs.max(1))?;
                continue;
            }
            // A person whose devices were all gone, or a device.
            let person = Hash(d.0);
            let waits = theirs.contains_key(&person);
            let who = before.get(&d).copied().or(waits.then_some(person));
            if who.is_none() && self.shelf.used_by(&d) == 0 {
                continue; // still nobody to tell
            }
            let count = self.shelf.count(&d);
            let heirs = who.and_then(|who| theirs.get(&who).cloned());
            let heirs = heirs.unwrap_or_default();
            if let Some(who) = who.filter(|_| heirs.is_empty()) {
                self.shelf.add_missed(&PublicKey(who.0), count)?;
            } else if waits || !heirs.iter().any(|h| before.get(h) == who.as_ref()) {
                for h in heirs {
                    self.shelf.add_missed(&h, count)?;
                }
            }
            self.shelf.close(&d)?;
        }
        Ok(())
    }

    pub(crate) fn gone(&mut self, peer: &PeerId) {
        self.here.remove(peer);
        self.room.remove(peer);
        self.due.remove(peer);
    }

    /// How many more frames can be queued for `peer`.
    pub(crate) fn has_room(&mut self, peer: PeerId, frames: usize) {
        self.room.insert(peer, frames);
    }

    fn used_up(&self, who: &Payer) -> bool {
        let most = self.tick + self.limits.points * POINT_EVERY;
        self.used.get(who).is_some_and(|until| *until >= most)
    }

    fn may(&self, identity: IdentityId, device: PublicKey) -> bool {
        !self.used_up(&Payer::Person(identity)) && !self.used_up(&Payer::Device(device))
    }

    fn pay(&mut self, identity: IdentityId, device: PublicKey, points: usize) {
        let each = [(Payer::Person(identity), 1), (Payer::Device(device), 2)];
        for (who, times) in each {
            let until = self.used.entry(who).or_insert(0);
            *until = (*until).max(self.tick) + times * points as u64 * POINT_EVERY;
        }
    }

    /// A frame from somebody who is signed in.
    pub(crate) fn handle(&mut self, from: Who, msg: MailMsg) -> Result<(), CoreError> {
        match msg {
            MailMsg::Collect => {
                let (tick, new) = (self.tick, !self.here.contains_key(&from.peer));
                let order = random_bytes().map_err(|_| CoreError::NoRandomness)?;
                let l = self.here.entry(from.peer).or_insert_with(|| Listener {
                    device: from.device,
                    order: u64::from_le_bytes(order),
                    speaks: false,
                    sent: BTreeMap::new(),
                    missed_at: None,
                    hello_at: tick,
                });
                if new || tick >= l.hello_at + AGAIN {
                    l.hello_at = tick;
                    // Who asks again may have lost what was sent, or couldn't
                    // save it. It doesn't wait as long as for somebody who
                    // doesn't answer.
                    for (_, tries) in l.sent.values_mut() {
                        *tries = 1.min(*tries);
                    }
                    let run = self.shelf.run();
                    self.out.push_back((from.peer, MailMsg::Hello { run }));
                }
                if new {
                    self.due.insert(from.peer);
                    self.tell_fetched(&from.device);
                }
            }
            MailMsg::Drop { to, envelope } => {
                let id = hash_blake3(&envelope);
                let answer = match self.take(&from, to, id, envelope)? {
                    Ok(receipt) => MailMsg::Dropped { id, receipt },
                    Err(why) => MailMsg::NotTaken { id, why },
                };
                self.out.push_back((from.peer, answer));
                self.is_due(&to);
            }
            MailMsg::Got { ids } => self.got(&from, ids),
            MailMsg::GotMissed { tally, count } => {
                self.shelf.told_missed(&from.device, &tally, count)?;
                if let Some(l) = self.here.get_mut(&from.peer) {
                    l.missed_at = None;
                }
            }
            MailMsg::Check { receipts } if self.may(from.identity, from.device) => {
                self.pay(from.identity, from.device, 1);
                let (known, lost): (Vec<_>, Vec<_>) =
                    receipts.into_iter().partition(|r| self.shelf.knows(r));
                self.lacks |= !lost.is_empty();
                let m = MailMsg::Checked { known, lost };
                self.out.push_back((from.peer, m));
            }
            _ => {} // not for a server, or too much of it
        }
        Ok(())
    }

    fn take(
        &mut self,
        from: &Who,
        to: PublicKey,
        id: EnvelopeId,
        envelope: Vec<u8>,
    ) -> Result<Result<Receipt, NotTaken>, CoreError> {
        if !self.may(from.identity, from.device) {
            // (When the file had to be set aside, or is from an earlier day,
            // everybody hands over again what was in it. Not for longer than
            // a day after the start: anybody can ask for a made-up receipt.)
            if !(self.shelf.damage().0 || self.lacks) || self.tick > DAY {
                self.floods.insert(from.identity);
            }
            return Ok(Err(NotTaken::Slow));
        }
        let slots = envelope.len().div_ceil(DATA);
        let person = self.people.get(&from.device) == Some(&from.identity);
        let taken = match self.people.get(&to).copied() {
            _ if !SIZES.contains(&envelope.len()) => Err(NotTaken::Size),
            Some(_) if person && self.unstated => Err(NotTaken::Soon),
            Some(whose) if person && whose == from.identity => {
                match self.keep_copy(from, to, id, envelope) {
                    // The same as for anything else, so that it can be told
                    // apart by nobody.
                    Ok(()) => Ok(self.shelf.receipt()?),
                    Err(why) => Err(why),
                }
            }
            Some(_) if person => self.keep(from, to, id, &envelope, slots)?,
            _ => Err(NotTaken::Gone),
        };
        let points = if taken.is_ok() { slots } else { 1 };
        self.pay(from.identity, from.device, points);
        Ok(taken)
    }

    fn keep(
        &mut self,
        from: &Who,
        to: PublicKey,
        id: EnvelopeId,
        envelope: &[u8],
        slots: usize,
    ) -> Result<Result<Receipt, NotTaken>, CoreError> {
        let lim = self.limits;
        let share = self.share();
        let whose = self.people.get(&to).copied().unwrap_or(from.identity);
        let theirs: Vec<&PublicKey> = self.devices(whose).collect();
        let most = share.div_ceil(theirs.len().max(1));
        let person: usize = theirs.iter().map(|d| self.shelf.used_by(d)).sum();
        let used = self.shelf.used_by(&to) + slots;
        let key = (to, from.identity);
        let (half, each) = match self.halves.get(&to) {
            Some(drawn) => *drawn,
            None => {
                // In a small mailbox less, but enough for a long letter.
                let each = lim.each * most / lim.slots.max(1);
                self.draw(most, each.max(lim.each.min(LEAST_EACH)))?
            }
        };
        let over_half = used > half;
        let brought = self.brought.get(&key).copied().unwrap_or(0) + slots;
        if used > most || person + slots > share || (over_half && brought > each) {
            return Ok(Err(NotTaken::Full));
        }
        let Some(receipt) = self.shelf.put(to, id, envelope)? else {
            return Ok(Err(NotTaken::Full));
        };
        self.halves.insert(to, (half, each));
        if over_half {
            self.brought.insert(key, brought);
        }
        Ok(Ok(receipt))
    }

    fn draw(&self, slots: usize, each: usize) -> Result<Half, CoreError> {
        if !self.limits.drawn {
            return Ok((slots / 2, each));
        }
        Ok((about(slots / 2)?, about(each)?))
    }

    fn keep_copy(
        &mut self,
        from: &Who,
        to: PublicKey,
        id: EnvelopeId,
        envelope: Vec<u8>,
    ) -> Result<(), NotTaken> {
        let bytes = |c: &Vec<Kept>| c.iter().map(|c| c.envelope.len()).sum::<usize>();
        // Only their own: nobody may hear of what others have here.
        let theirs = self.devices(from.identity);
        let theirs = theirs.filter_map(|d| Some((*d, bytes(self.copies.get(d)?))));
        let mut each: BTreeMap<PublicKey, usize> = theirs.collect();
        let share = self.limits.all_copies / self.members();
        let mine = each.remove(&to).unwrap_or(0) + envelope.len();
        if mine > self.limits.copies {
            return Err(NotTaken::Full);
        }
        // How many of which have to go, so that no device has less than `to`.
        let mut all = each.values().sum::<usize>() + mine;
        let mut go: BTreeMap<PublicKey, usize> = BTreeMap::new();
        while all > share {
            let most = each.iter_mut().max_by_key(|(_, n)| **n);
            let Some((d, n)) = most.filter(|(_, n)| **n > mine) else {
                return Err(NotTaken::Full);
            };
            let count = go.entry(*d).or_default();
            let copy = self.copies.get(d).and_then(|c| c.get(*count));
            let size = copy.map_or(*n, |c| c.envelope.len());
            (*n, all, *count) = (n.saturating_sub(size), all - size, *count + 1);
        }
        for (d, n) in go {
            let theirs = self.copies.entry(d).or_default();
            let old: Vec<Kept> = theirs.drain(..n.min(theirs.len())).collect();
            for c in old {
                let of = self.dropped.entry(c.from).or_default();
                if of.len() < MAX_FETCHED {
                    of.push(c.id);
                }
                self.tell_fetched(&c.from);
            }
        }
        let copies = self.copies.entry(to).or_default();
        if copies.iter().all(|c| c.id != id) {
            copies.push(Kept {
                id,
                envelope,
                from: from.device,
                way: None,
            });
        }
        Ok(())
    }

    fn got(&mut self, from: &Who, ids: Vec<EnvelopeId>) {
        // Also from somebody who has used up their points: what they got would
        // be sent again and again, and they pay for that. Made-up ones cost
        // little: they aren't looked for among the copies.
        let named: BTreeSet<EnvelopeId> = ids.into_iter().collect();
        let mut ids = named.clone();
        ids.retain(|id| !self.shelf.remove(&from.device, id));
        let mut found = named.len() - ids.len();
        let sent = self.here.get(&from.peer).map(|l| &l.sent);
        ids.retain(|id| sent.is_some_and(|s| s.contains_key(id)));
        let copies = self.copies.get_mut(&from.device);
        let mut fetched = Vec::new();
        if let Some(copies) = copies.filter(|_| !ids.is_empty()) {
            copies.retain(|c| {
                let got = ids.contains(&c.id);
                if got {
                    fetched.push((c.from, c.id));
                }
                !got
            });
        }
        found += fetched.len();
        for (by, id) in fetched {
            // If its app never comes for them, it hands them over again
            // some day, and nobody is hurt.
            let of = self.fetched.entry(by).or_default();
            if of.len() < MAX_FETCHED {
                of.push(id);
            }
            self.tell_fetched(&by);
        }
        if found == 0 {
            self.pay(from.identity, from.device, 1);
        }
        if let Some(l) = self.here.get_mut(&from.peer) {
            l.speaks = true;
            l.sent.retain(|id, _| !named.contains(id));
        }
        if self.shelf.used_by(&from.device) == 0 {
            self.brought.retain(|(to, _), _| *to != from.device);
            self.halves.remove(&from.device);
        }
        self.is_due(&from.device);
    }

    fn is_due(&mut self, device: &PublicKey) {
        let theirs = self.here.iter().filter(|(_, l)| l.device == *device);
        self.due.extend(theirs.map(|(p, _)| *p));
    }

    /// Tells a device which of its copies were fetched and which had to go,
    /// if it is here.
    fn tell_fetched(&mut self, device: &PublicKey) {
        let peer = self.here.iter().find(|(_, l)| l.device == *device);
        let Some(peer) = peer.map(|(p, _)| *p) else {
            return;
        };
        for ids in self
            .fetched
            .remove(device)
            .unwrap_or_default()
            .chunks(MAX_IDS)
        {
            let ids = ids.to_vec();
            self.out.push_back((peer, MailMsg::Fetched { ids }));
        }
        for id in self.dropped.remove(device).unwrap_or_default() {
            let why = NotTaken::Full;
            self.out.push_back((peer, MailMsg::NotTaken { id, why }));
        }
    }

    /// What waits for a session, as far as there is room.
    fn waiting_for(
        &mut self,
        peer: PeerId,
        room: usize,
        out: &mut Vec<(PeerId, MailMsg)>,
    ) -> Result<(), CoreError> {
        let tick = self.tick;
        let Some(l) = self.here.get_mut(&peer) else {
            return Ok(());
        };
        let device = l.device;
        if let Some((tally, count)) = self.shelf.missed(&device)
            && l.missed_at.is_none_or(|t| tick >= t + AGAIN)
        {
            l.missed_at = Some(tick);
            out.push((peer, MailMsg::Missed { tally, count }));
        }
        // An app that is still catching up confirms nothing. It isn't sent
        // more than the first ones, and doesn't pay for them.
        let mut under_way = l.sent.values().filter(|(_, tries)| *tries < TRIES).count();
        if !l.speaks {
            under_way = l.sent.len();
        }
        let speaks = l.speaks;
        let (mut next, mut again) = (Vec::new(), 0);
        for id in in_order(&self.shelf, &self.copies, &device, l.order) {
            if next.len() >= room.min(WINDOW) {
                break;
            }
            match l.sent.get(&id) {
                None if under_way < WINDOW => {
                    under_way += 1;
                    next.push(id);
                }
                Some((t, tries)) if tick >= t + (AGAIN << tries.min(&6)) / 2 => {
                    again += 1;
                    next.push(id);
                }
                _ => {}
            }
        }
        let whose = self.people.get(&device).copied();
        if again > 0
            && speaks
            && let Some(whose) = whose
        {
            self.pay(whose, device, again);
        }
        for id in next {
            let copies = self.copies.get(&device).into_iter().flatten();
            let found = match copies.into_iter().find(|c| c.id == id) {
                Some(c) => {
                    let way = c.way.clone().or_else(|| self.shelf.way_soon(&id));
                    Some((c.envelope.clone(), way))
                }
                None => self.shelf.get(&device, &id)?,
            };
            let Some((envelope, way)) = found else {
                continue;
            };
            if let Some(l) = self.here.get_mut(&peer) {
                let sent = l.sent.entry(id).or_insert((tick, 0));
                *sent = (tick, sent.1 + 1);
            }
            out.push((peer, MailMsg::Mail { id, way, envelope }));
        }
        Ok(())
    }

    /// Once per tick. `date` is what the clock says, in days.
    pub(crate) fn tick(&mut self, date: u32) -> Result<(), CoreError> {
        self.tick += 1;
        let tick = self.tick;
        let tree = self.shelf.go_on()?;
        self.is_built(tree);
        if date != self.shelf.date() && self.day_at.is_none_or(|t| tick >= t + DAY) {
            self.day_at = Some(tick);
            self.shelf.date_is(date)?;
            self.swept = None;
        }
        if self.swept.is_none_or(|t| tick >= t + SWEEP) {
            self.swept = Some(tick);
            self.shelf.sweep()?;
            self.used.retain(|_, until| *until > tick);
        }
        if tick.is_multiple_of(AGAIN) {
            self.due.extend(self.here.keys());
        }
        Ok(())
    }

    /// The order in which it sends what waits for a session (tests).
    #[cfg(test)]
    pub(crate) fn order(&self, peer: &PeerId) -> Vec<EnvelopeId> {
        let l = &self.here[peer];
        in_order(&self.shelf, &self.copies, &l.device, l.order)
    }

    #[cfg(test)]
    pub(crate) fn shelf(&mut self) -> &mut Shelf {
        &mut self.shelf
    }

    /// What to send. Everything that it confirms is on the disk by then.
    pub(crate) fn drain(&mut self) -> Result<Vec<(PeerId, MailMsg)>, CoreError> {
        if !self.shelf.sync() {
            // Not for certain. Their apps ask again.
            self.out
                .retain(|(_, m)| !matches!(m, MailMsg::Dropped { .. }));
        }
        let mut out: Vec<(PeerId, MailMsg)> = self.out.drain(..).collect();
        for peer in std::mem::take(&mut self.due) {
            // The other half is for everything that can't wait.
            let room = self.room.get(&peer).map_or(WINDOW, |r| r / 2);
            if room < WINDOW {
                self.due.insert(peer);
            }
            self.waiting_for(peer, room, &mut out)?;
        }
        Ok(out)
    }
}
