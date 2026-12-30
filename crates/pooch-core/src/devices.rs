//! Your devices in one community (spike 15): the list, and removing one.
//!
//! Every device of an identity is an equal, so any of them may remove any
//! other, and itself. The rule everyone applies is in `pooch-identity`; this
//! only refuses what is probably a slip: the last device, and the one you
//! are using, unless that was asked for.
//!
//! A device has no name that others see. `device add` notes the one the new
//! device gave itself, on this device only (in `profile.json`).
//!
//! **Removing one is a request to the server** (spike 17). A removal voids
//! whatever the removed device signed without the removal knowing, so the
//! server only takes one that has seen all of that but the last few seconds
//! (`pooch_sync::NotTaken`). Whether it has, only the server can say. So
//! this device notes the wish, also offline. While it is connected it signs
//! the removal on top of all that the server said it has, hands it over
//! ([`Control::RemoveDevice`]), and does so again every second until the
//! removal has come back as part of the history. Nothing is stored here
//! before that: a removal that isn't taken leaves no trace, and nothing
//! builds on it.

use std::collections::BTreeSet;
use std::ops::Bound;

use pooch_crypto::PublicKey;
use pooch_wire::body::{Body, DeviceChange};
use pooch_wire::{EntryId, SignedEntry};

use crate::control::Control;
use crate::entries::{entry_on, next_seq, tie_entry};
use crate::error::CoreError;
use crate::member::{AuthState, MemberCore};
use crate::report::{MAX_OWN, MAX_TIED};

/// Ticks (1 s) between two tries to hand something in.
pub(crate) const TRY_AGAIN: u64 = 20;

/// The longest device name kept, in characters.
const NAME_MAX: usize = 40;
/// Digits of a device's ID that are enough to name it.
const ID_MIN: usize = 6;
/// Digits shown when two devices share the first [`ID_MIN`].
const ID_LONG: usize = 16;

const LOOK: &str = "See your devices with `pooch device list`.";

/// One of your current devices.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MyDevice {
    /// Its key.
    pub key: PublicKey,
    /// `device-3fa2c1`, longer if another of your devices starts the same.
    pub id: String,
    /// What it is called here, if this device knows.
    pub name: Option<String>,
    /// The one this is running on.
    pub this: bool,
    /// The device that added it, and when by that device's clock (ms).
    /// `None` for your first device, and for one your recovery code named.
    pub added: Option<(PublicKey, u64)>,
    /// When your recovery code named it (ms), by the clock of the device
    /// that did that (spike 17).
    pub recovered: Option<u64>,
    /// When this device learned that it was added (ms), if it told you so
    /// (spike 16).
    pub learned: Option<u64>,
    /// You were told that it was added and haven't answered yet.
    pub new: bool,
    /// You removed it here, and the server hasn't let go of it yet.
    pub leaving: bool,
}

impl MyDevice {
    /// The whole key as hex digits: an ID that is never ambiguous.
    pub fn hex(&self) -> String {
        hex(&self.key)
    }
}

/// What [`MemberCore::remove_device`] only does if told that it is meant.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OnPurpose {
    /// Remove the device this is running on.
    pub this_device: bool,
    /// Remove your last device. Nobody can be you after that.
    pub last_device: bool,
}

fn hex(key: &PublicKey) -> String {
    pooch_crypto::to_hex(&key.0)
}

pub(crate) fn id_of(key: &PublicKey, all: &BTreeSet<PublicKey>) -> String {
    let h = hex(key);
    // They are sorted, so one that starts the same is next to it.
    let next = (Bound::Excluded(*key), Bound::Unbounded);
    let twin = all
        .range(..*key)
        .next_back()
        .into_iter()
        .chain(all.range(next).next())
        .any(|o| hex(o).starts_with(&h[..ID_MIN]));
    let digits = if twin { ID_LONG } else { ID_MIN };
    format!("device-{}", &h[..digits])
}

/// What a new device calls itself, made fit to print.
fn clean(name: &str) -> String {
    let shown: String = name.chars().filter(|c| !c.is_control()).collect();
    shown.trim().chars().take(NAME_MAX).collect()
}

/// The removal of `gone` that `store` has and that counts (tests).
#[cfg(test)]
pub(crate) fn removal_of(
    store: &pooch_log::CommunityStore,
    gone: &PublicKey,
) -> Option<pooch_wire::EntryId> {
    let view = store.membership();
    let mut all = view.entries().iter();
    let it = all.find(|e| {
        let body = Body::decode(e.entry().kind, &e.entry().body);
        matches!(body, Ok(Body::DeviceRemove(b)) if b.device == *gone) && view.is_effective(&e.id())
    });
    it.map(pooch_wire::SignedEntry::id)
}

impl MemberCore {
    /// Your current devices in this community, first to last.
    pub fn my_devices(&self) -> Vec<MyDevice> {
        let (view, me) = (self.store().membership(), self.identity());
        let all = view.devices_of(&me);
        let keys: BTreeSet<PublicKey> = all.iter().map(|(k, _)| *k).collect();
        let mine = self.profile.device.public();
        all.into_iter()
            .map(|(key, added)| {
                let told = self.learned_of_device(&key);
                MyDevice {
                    key,
                    id: id_of(&key, &keys),
                    name: self.device_name(&key),
                    this: key == mine,
                    added,
                    recovered: view.recovered_at(&me, &key),
                    learned: told.map(|(at, _)| at),
                    new: told.is_some_and(|(_, new)| new),
                    leaving: self.profile.config.removing.contains(&hex(&key)),
                }
            })
            .collect()
    }

    /// What this device calls one of yours, if it knows.
    pub(crate) fn device_name(&self, key: &PublicKey) -> Option<String> {
        let config = &self.profile.config;
        let this = *key == self.profile.device.public();
        let own = this.then_some(&config.device_name);
        own.or(config.device_names.get(&hex(key)))
            .map(|n| clean(n))
            .filter(|n| !n.is_empty())
    }

    /// Notes what a device you just added calls itself. Only here.
    pub fn name_device(&mut self, key: &PublicKey, name: &str) -> Result<(), CoreError> {
        let name = clean(name);
        self.profile.config.device_names.insert(hex(key), name);
        self.profile.save_config()
    }

    /// The current device of yours that `which` means: its name, or its ID
    /// or the start of it (6 digits or more). One that could be two is
    /// never guessed.
    pub fn find_device(&self, which: &str) -> Result<MyDevice, CoreError> {
        let w = which.trim().to_lowercase();
        let digits = w.strip_prefix("device-").unwrap_or(&w);
        let mut hits: Vec<MyDevice> = self
            .my_devices()
            .into_iter()
            .filter(|d| {
                let by_id = digits.len() >= ID_MIN && hex(&d.key).starts_with(digits);
                by_id || d.name.as_ref().is_some_and(|n| n.to_lowercase() == w)
            })
            .collect();
        match (hits.pop(), hits.is_empty()) {
            (Some(one), true) => Ok(one),
            (None, _) => Err(CoreError::Cannot(
                format!("None of your devices here is \"{}\".", which.trim()),
                LOOK,
            )),
            (Some(last), false) => {
                hits.push(last);
                let ids: Vec<&str> = hits.iter().map(|d| d.id.as_str()).collect();
                Err(CoreError::Cannot(
                    format!(
                        "More than one of your devices could be \"{}\": {}. Nothing was changed.",
                        which.trim(),
                        ids.join(", ")
                    ),
                    "Use the ID.",
                ))
            }
        }
    }

    /// Removes one of your devices from your account in this community, as
    /// soon as the server can be reached ([`MemberCore::is_removing`]). It
    /// can't be undone, and that key can't be added again.
    pub fn remove_device(&mut self, key: &PublicKey, meant: OnPurpose) -> Result<(), CoreError> {
        self.check_in()?;
        let mut mine = self.my_devices();
        mine.retain(|d| !d.leaving || d.key == *key);
        let Some(d) = mine.iter().find(|d| d.key == *key) else {
            return Err(CoreError::Cannot(
                "That isn't one of your devices here any more.".into(),
                LOOK,
            ));
        };
        if mine.len() == 1 && !meant.last_device {
            return Err(CoreError::Cannot(
                "That is your only device here. Without it only your recovery code can bring you back into this community, if you saved it.".into(),
                "Add another device first (`pooch device add`), or say --last-device if you mean it.",
            ));
        }
        if mine.len() > 1 && d.this && !meant.this_device {
            return Err(CoreError::Cannot(
                "That is the device you're using now.".into(),
                "Say --this-device if you mean it, or remove it from another of your devices.",
            ));
        }
        if !d.leaving {
            self.profile.config.removing.push(d.hex());
            self.profile.save_config()?;
        }
        self.hand_in_removals()
    }

    /// Whether a device you removed still waits for the server to let go of
    /// it. Until then nothing you write goes out: it could read it.
    pub fn is_removing(&self) -> bool {
        !self.profile.config.removing.is_empty()
    }

    /// Notes which removals are through, and every second asks for the rest.
    pub(crate) fn run_removals(&mut self, tick: u64) -> Result<(), CoreError> {
        if !self.is_removing() {
            return Ok(());
        }
        let now = self.store().membership().devices_of(&self.identity());
        let now: BTreeSet<String> = now.iter().map(|(k, _)| hex(k)).collect();
        let before = self.profile.config.removing.len();
        self.profile.config.removing.retain(|k| now.contains(k));
        if self.profile.config.removing.len() != before {
            self.profile.save_config()?;
        }
        if tick.is_multiple_of(TRY_AGAIN) {
            self.hand_in_removals()?;
        }
        Ok(())
    }

    fn hand_in_removals(&mut self) -> Result<(), CoreError> {
        if *self.auth() != AuthState::Ready {
            return Ok(());
        }
        let me = self.profile.device.public();
        let gone = self.profile.config.removing.iter();
        let gone = gone.filter_map(|k| crate::profile::parse_hex32(k).map(PublicKey));
        let mut gone: Vec<PublicKey> = gone.collect();
        // This one last, and only once the others are through: after that
        // it can't remove anything, and one of the others may have to be
        // signed again.
        if gone.len() > 1 {
            gone.retain(|k| *k != me);
        }
        self.tie_loose_ends()?;
        for device in gone {
            // The server must have what a removal builds on, and changes of
            // this device's own may still wait there for a long time. So it
            // builds on what the server said that it has. (Not when this
            // device removes itself: whatever still waits would be void.)
            let c = self.store().community();
            let latest = self.node.statements().max_by_key(|s| s.seq);
            let theirs = latest.map(|s| s.heads_of(&c)).unwrap_or_default();
            let here = |h: &EntryId| self.store().contains(h);
            let seq = next_seq(self.node.store(), &me, self.profile.config.next_seq);
            let on = |parents: Vec<EntryId>| {
                entry_on(
                    parents,
                    c,
                    &self.profile.device,
                    self.identity(),
                    seq,
                    &Body::DeviceRemove(DeviceChange { device }),
                    (self.clock)(),
                )
            };
            // That can be an old statement, repeated. Then the removal
            // would void what the device did since, or not count at all.
            let is_safe = |e: &SignedEntry| {
                let view = self.store().membership();
                view.counted_when_signed(e) && view.voided_by_removal(e).is_empty()
            };
            let known = device != me
                && !theirs.is_empty()
                && theirs.len() <= MAX_OWN
                && theirs.iter().all(here);
            let e = known.then(|| on(theirs.to_vec())).filter(is_safe);
            let e = match e {
                Some(e) => e,
                None => {
                    let mine = self.store().heads(&c);
                    if mine.len() > MAX_OWN {
                        continue; // the server ties them
                    }
                    on(mine)
                }
            };
            // Never the same number twice, taken or not.
            self.profile.config.next_seq = seq + 1;
            self.profile.save_config()?;
            let entry = e.bytes().to_vec();
            self.send_control(&Control::RemoveDevice { entry });
        }
        Ok(())
    }

    /// If the membership log has more loose ends than an entry that is
    /// handed over can cite, because somebody scattered them on purpose,
    /// ties them together: this person's name once more, on top of them.
    /// The server does the same for a recovery.
    pub(crate) fn tie_loose_ends(&mut self) -> Result<(), CoreError> {
        loop {
            let store = self.node.store();
            let heads = store.heads(&store.community());
            if heads.len() <= MAX_OWN {
                return Ok(());
            }
            for some in heads.chunks(MAX_TIED) {
                let store = self.node.store();
                let key = &self.profile.device;
                let seq = next_seq(store, &key.public(), self.profile.config.next_seq);
                let author = self.identity();
                let e = tie_entry(store, key, author, seq, some.to_vec(), (self.clock)());
                self.profile.config.next_seq = seq + 1;
                self.profile.save_config()?;
                self.node
                    .add_local(e.bytes())
                    .map_err(|err| CoreError::Rejected(format!("{err:?}")))?;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_get_longer_only_for_devices_that_start_the_same() {
        let mut a = [0xab; 32];
        let mut b = a;
        a[5] = 1;
        b[5] = 2;
        let c = PublicKey([0xcd; 32]);
        let (a, b) = (PublicKey(a), PublicKey(b));
        let all = BTreeSet::from([a, b, c]);
        assert_eq!(id_of(&c, &all), "device-cdcdcd");
        assert_eq!(id_of(&a, &all), "device-ababababab01abab");
        assert_eq!(id_of(&b, &all), "device-ababababab02abab");
        assert_eq!(id_of(&a, &BTreeSet::from([a, c])), "device-ababab");
    }

    #[test]
    fn a_name_cant_carry_control_characters_or_go_on_for_ever() {
        assert_eq!(clean(" phone\u{1b}[2J\n"), "phone[2J");
        assert_eq!(clean(&"x".repeat(500)).len(), NAME_MAX);
    }
}
