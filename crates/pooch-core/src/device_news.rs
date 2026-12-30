//! Telling you that a device was added to your account in this community, or
//! removed from it (spike 16).
//!
//! Everything needed is in the membership log, which every member holds. So
//! nothing is asked and nothing is sent: this only remembers what **this
//! device** already told you.
//!
//! - **Each change once.** After every change to the log, and at every
//!   start, your devices are compared with what was told last.
//! - **Not what this device did itself,** and not what had happened before
//!   it became your device: that is history, not news.
//! - **It stays until you answer** ([`MemberCore::answer_device_news`]).
//! - **On this device only,** in `devices-told.json` in this community's
//!   profile folder: owner-only (0600 on Unix), not encrypted. It has a line
//!   for each device you were told about and nothing about the others: its
//!   key, whether it was yours when you were told, when this device learned
//!   of it, a number that puts these in order, and what you haven't answered
//!   yet.
//! - **Fails safe.** If that file is damaged or gone, you are told again
//!   ([`DeviceNews::again`]). If it can't be written, you are told again at
//!   the next start.
//! - **Not for agents.** An agent's profile keeps no such file and tells
//!   nothing, neither about its owner's devices nor its own.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use pooch_auth::DeviceFate;
use pooch_crypto::PublicKey;
use pooch_store::files::{Privacy, read_optional, write_atomic};
use serde::{Deserialize, Serialize};

use crate::devices::id_of;
use crate::error::CoreError;
use crate::member::{CoreEvent, MemberCore};
use crate::profile::{ProfileKind, parse_hex32};

/// File name in a member profile.
pub const FILE: &str = "devices-told.json";
const VERSION: u32 = 1;

/// When the clock of the device that signed a change is this far from when
/// this device learned of it, both times are told (ms).
const FAR_APART: u64 = 24 * 3_600_000;

/// What happened to a device.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeviceChanged {
    /// It was added.
    Added,
    /// It was removed.
    Removed,
    /// Both, and you hadn't answered about the first or didn't know of it.
    AddedAndRemoved,
}

/// What is remembered about a device you were told about.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Told {
    /// It was yours then.
    yours: bool,
    /// When this device learned of it (ms, this device's clock).
    learned: u64,
    /// Counts up with each time there was something to tell, so that an
    /// answer covers what you were shown and nothing later.
    turn: u64,
    /// What you haven't answered yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    open: Option<DeviceChanged>,
    /// It may have been told before ([`DeviceNews::again`]).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    again: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Saved {
    version: u32,
    devices: BTreeMap<String, Told>,
}

/// What one profile remembers.
pub(crate) struct News {
    path: PathBuf,
    told: BTreeMap<PublicKey, Told>,
    /// There was no file, or it couldn't be read: nobody knows what was
    /// told.
    lost: bool,
    /// The log changed since the last look.
    pub(crate) due: bool,
}

/// Says how many there are, never which: this must not end up in a log.
impl std::fmt::Debug for News {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("News")
            .field("told", &self.told.len())
            .finish_non_exhaustive()
    }
}

/// All of it or nothing: with one wrong line, the others can't be trusted
/// either.
fn parse(bytes: &[u8]) -> Option<BTreeMap<PublicKey, Told>> {
    let saved: Saved = serde_json::from_slice(bytes).ok()?;
    if saved.version != VERSION {
        return None;
    }
    let lines = saved.devices.into_iter();
    lines
        .map(|(key, told)| parse_hex32(&key).map(|k| (PublicKey(k), told)))
        .collect()
}

impl News {
    /// Reads what was told from `dir`. Never fails: see the module docs.
    pub(crate) fn open(dir: &Path) -> News {
        let path = dir.join(FILE);
        let told = match read_optional(&path) {
            Ok(Some(b)) => parse(&b),
            _ => None,
        };
        News {
            path,
            lost: told.is_none(),
            told: told.unwrap_or_default(),
            due: true,
        }
    }

    fn turn(&self) -> u64 {
        self.told.values().map(|t| t.turn).max().unwrap_or(0)
    }

    fn save(&self, told: &BTreeMap<PublicKey, Told>) -> Result<(), CoreError> {
        let saved = Saved {
            version: VERSION,
            devices: told
                .iter()
                .map(|(k, t)| (pooch_crypto::to_hex(&k.0), *t))
                .collect(),
        };
        let json = serde_json::to_vec_pretty(&saved)
            .map_err(|e| CoreError::corrupt(&self.path, &e.to_string()))?;
        write_atomic(&self.path, &json, Privacy::OwnerOnly)?;
        Ok(())
    }

    /// Compares what became of the devices with what was told. True if
    /// there is something new to tell.
    fn compare(&mut self, fates: &[DeviceFate], me: &PublicKey, now: u64, again: bool) -> bool {
        let mut told = self.told.clone();
        let turn = self.turn() + 1;
        let mut news = false;
        for f in fates.iter().filter(|f| f.device != *me) {
            if f.ours {
                // You decided that yourself, with your recovery code (spike
                // 17). It also answers whatever was open about it.
                if let Some(t) = told.get_mut(&f.device) {
                    t.yours = f.now;
                    t.open = None;
                }
                continue;
            }
            let last = told.get(&f.device).copied();
            let was = last.map(|t| t.yours).or(f.before);
            if was == Some(f.now) {
                continue;
            }
            let by_me = f.added.is_some_and(|(by, _)| by == *me);
            let open = if f.now {
                if by_me {
                    continue;
                }
                DeviceChanged::Added
            } else if f.removed.iter().any(|(by, _)| by == me) {
                // You did that here, so you know. It also answers whatever
                // was open about it.
                if let Some(t) = told.get_mut(&f.device) {
                    t.yours = false;
                    t.open = None;
                }
                continue;
            } else {
                let unanswered = last.is_some_and(|t| t.open == Some(DeviceChanged::Added));
                if unanswered || (was.is_none() && !by_me) {
                    DeviceChanged::AddedAndRemoved
                } else {
                    DeviceChanged::Removed
                }
            };
            news = true;
            told.insert(
                f.device,
                Told {
                    yours: f.now,
                    learned: now,
                    turn,
                    open: Some(open),
                    again,
                },
            );
        }
        // Also when nothing changed but there was no file: from here on it
        // is known that nothing was.
        if told != self.told || self.lost {
            // If it can't be saved, the next start tells again.
            self.lost = self.save(&told).is_err();
            self.told = told;
        }
        news
    }
}

/// A device that is named in some news.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NamedDevice {
    /// Its key.
    pub key: PublicKey,
    /// `device-3fa2c1`, longer if another device you have or had starts the
    /// same.
    pub id: String,
    /// What it is called here, if this device knows.
    pub name: Option<String>,
    /// It is one of your devices now.
    pub yours: bool,
    /// It is the one this runs on.
    pub this: bool,
}

/// Something that happened to one of your devices, and that you haven't
/// answered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceNews {
    /// Which device.
    pub device: NamedDevice,
    /// What happened to it.
    pub what: DeviceChanged,
    /// The device that added it. `None` for your very first one.
    pub added_by: Option<NamedDevice>,
    /// The device that removed it. `None` if nobody did: it is out because
    /// the device that added it was removed at that moment.
    pub removed_by: Option<NamedDevice>,
    /// When (ms): by the clock of the device that did it, or if `claimed`
    /// is there, when this device learned of it.
    pub when: u64,
    /// What the clock of the device that did it said, if that is more than
    /// a day away from when this device learned of it. Either this device
    /// was offline, or that clock is wrong, or it lies.
    pub claimed: Option<u64>,
    /// Nobody's device did it, but your recovery code (spike 17): then
    /// neither [`DeviceNews::added_by`] nor [`DeviceNews::removed_by`] is
    /// there.
    pub by_code: bool,
    /// What this device had told you before was lost, so you may know this
    /// already.
    pub again: bool,
}

/// Whether a time another device claims is too far from when this one
/// learned of it to be told by itself.
pub fn far_apart(learned: u64, claimed: u64) -> bool {
    learned.abs_diff(claimed) > FAR_APART
}

/// The time to tell, and the claimed one if it is far from it.
fn times(learned: u64, claimed: u64) -> (u64, Option<u64>) {
    if far_apart(learned, claimed) {
        (learned, Some(claimed))
    } else {
        (claimed, None)
    }
}

impl MemberCore {
    /// Whether this profile tells about devices: a person's does, an
    /// agent's doesn't.
    fn tells(&self) -> bool {
        self.profile.config.kind == ProfileKind::Member
    }

    fn fates(&self) -> Vec<DeviceFate> {
        let me = self.profile.device.public();
        let view = self.store().membership();
        view.device_fates(&self.identity(), &me)
    }

    /// Looks for changes to your devices. `opening`: before anything new
    /// came in, so what there is may have been told in an earlier run.
    pub(crate) fn look_at_devices(&mut self, opening: bool) {
        if !std::mem::take(&mut self.news.due) || !self.tells() {
            return;
        }
        let me = self.profile.device.public();
        let fates = self.fates();
        // This device's own entry isn't here yet: it is just being linked,
        // and can't tell history from news.
        if !fates.iter().any(|f| f.device == me) {
            return;
        }
        let now = (self.clock)();
        let again = opening && self.news.lost;
        if self.news.compare(&fates, &me, now, again) {
            self.emit(CoreEvent::DeviceNews);
        }
    }

    /// What happened to your devices and you haven't answered yet, in the
    /// order this device learned of it. For your own eyes: nothing that is
    /// sent, logged or shown to an agent may be made from it.
    pub fn device_news(&self) -> Vec<DeviceNews> {
        if !self.news.told.values().any(|t| t.open.is_some()) {
            return Vec::new();
        }
        let fates = self.fates();
        let keys: BTreeSet<PublicKey> = fates.iter().map(|f| f.device).collect();
        let yours: BTreeSet<PublicKey> = fates.iter().filter(|f| f.now).map(|f| f.device).collect();
        let me = self.profile.device.public();
        let named = |key: &PublicKey| NamedDevice {
            key: *key,
            id: id_of(key, &keys),
            name: self.device_name(key),
            yours: yours.contains(key),
            this: *key == me,
        };
        let mut out: Vec<(u64, DeviceNews)> = Vec::new();
        for f in &fates {
            let Some(told) = self.news.told.get(&f.device) else {
                continue;
            };
            let Some(what) = told.open else { continue };
            let removed = f.removed.first();
            let signed = match what {
                DeviceChanged::Added => f.added,
                _ => removed.copied(),
            };
            // Nobody signed that it is out: when this device learned of it.
            let signed = f.recovery.or(signed.map(|(_, ts)| ts));
            let (when, claimed) = match signed {
                Some(ts) => times(told.learned, ts),
                None => (told.learned, None),
            };
            out.push((
                told.turn,
                DeviceNews {
                    device: named(&f.device),
                    what,
                    added_by: f.added.map(|(by, _)| named(&by)),
                    removed_by: removed.map(|(by, _)| named(by)),
                    when,
                    claimed,
                    by_code: f.recovery.is_some(),
                    again: told.again,
                },
            ));
        }
        // Stable: what was learned at once stays in the log's order.
        out.sort_by_key(|(turn, _)| *turn);
        out.into_iter().map(|(_, n)| n).collect()
    }

    /// You have seen the news up to this point ([`MemberCore::news_turn`]
    /// when you were told) and don't need them again. What happened since
    /// stays, also to the same device.
    pub fn answer_device_news(&mut self, until: u64) -> Result<(), CoreError> {
        let mut told = self.news.told.clone();
        for t in told.values_mut().filter(|t| t.turn <= until) {
            t.open = None;
            t.again = false;
        }
        if told == self.news.told {
            return Ok(());
        }
        // Saved first: what was answered must stay answered.
        self.news.save(&told)?;
        self.news.told = told;
        Ok(())
    }

    /// How far the news go that [`MemberCore::device_news`] tells now.
    pub fn news_turn(&self) -> u64 {
        self.news.turn()
    }

    /// When this device learned that `key` was added, if it told you.
    pub(crate) fn learned_of_device(&self, key: &PublicKey) -> Option<(u64, bool)> {
        let t = self.news.told.get(key).filter(|t| t.yours)?;
        Some((t.learned, t.open == Some(DeviceChanged::Added)))
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    const ME: PublicKey = PublicKey([1; 32]);
    const OLD: PublicKey = PublicKey([2; 32]);
    const NEW: PublicKey = PublicKey([0xab; 32]);

    fn fate(now: bool, removed: &[PublicKey]) -> DeviceFate {
        DeviceFate {
            device: NEW,
            added: Some((OLD, 5)),
            removed: removed.iter().map(|k| (*k, 6)).collect(),
            now,
            before: None,
            recovery: None,
            ours: false,
        }
    }

    fn open_of(n: &News) -> Option<DeviceChanged> {
        n.told.get(&NEW).and_then(|t| t.open)
    }

    #[test]
    fn the_file_is_owner_only_and_holds_only_what_was_told() {
        let d = tempfile::tempdir().unwrap();
        let mut n = News::open(d.path());
        assert!(n.compare(&[fate(true, &[])], &ME, 9, false));
        let path = d.path().join(FILE);
        let text = std::fs::read_to_string(&path).unwrap();
        let v: serde_json::Value = serde_json::from_str(&text).unwrap();
        let want = serde_json::json!({
            "version": 1,
            "devices": { "ab".repeat(32): { "yours": true, "learned": 9, "turn": 1, "open": "added" } }
        });
        assert_eq!(v, want);
        let private = pooch_store::files::check_private(&path).unwrap();
        let exposed = matches!(private, pooch_store::files::PrivacyCheck::Exposed(_));
        assert!(!exposed, "{private:?}");
        assert!(!format!("{n:?}").contains("ab"), "{n:?}");
    }

    #[test]
    fn a_change_is_told_once_and_a_second_change_again() {
        let d = tempfile::tempdir().unwrap();
        let mut n = News::open(d.path());
        assert!(n.compare(&[fate(true, &[])], &ME, 9, false));
        assert!(!n.compare(&[fate(true, &[])], &ME, 10, false));
        let mut n = News::open(d.path());
        assert!(!n.compare(&[fate(true, &[])], &ME, 11, false));
        assert_eq!(open_of(&n), Some(DeviceChanged::Added), "until answered");
        // Gone before you answered: one piece of news about both.
        assert!(n.compare(&[fate(false, &[OLD])], &ME, 12, false));
        assert_eq!(open_of(&n), Some(DeviceChanged::AddedAndRemoved));
        assert!(!n.compare(&[fate(false, &[OLD])], &ME, 13, false));
    }

    #[test]
    fn removing_it_here_answers_what_was_open() {
        let d = tempfile::tempdir().unwrap();
        let mut n = News::open(d.path());
        assert!(n.compare(&[fate(true, &[])], &ME, 9, false));
        assert!(!n.compare(&[fate(false, &[OLD, ME])], &ME, 10, false));
        assert_eq!(open_of(&n), None);
        let mut n = News::open(d.path());
        assert!(!n.compare(&[fate(false, &[OLD, ME])], &ME, 11, false));
    }

    #[test]
    fn a_damaged_file_counts_for_nothing() {
        let key = "ab".repeat(32);
        let line = r#"{"yours":true,"learned":9,"turn":1}"#;
        let good = format!(r#"{{"version":1,"devices":{{"{key}":{line}}}}}"#);
        for (what, text) in [
            ("cut off", good[..good.len() - 9].to_string()),
            ("empty", String::new()),
            ("not JSON", "told: everything".into()),
            (
                "another version",
                good.replace("version\":1", "version\":2"),
            ),
            ("a bad key", good.replace(&key, "ab")),
            (
                "something unknown",
                good.replace("\"yours\"", "\"x\":1,\"yours\""),
            ),
            (
                "an unknown answer",
                good.replace("\"turn\":1", "\"turn\":1,\"open\":\"maybe\""),
            ),
        ] {
            let d = tempfile::tempdir().unwrap();
            std::fs::write(d.path().join(FILE), text).unwrap();
            let mut n = News::open(d.path());
            assert!(n.lost, "{what}");
            assert!(n.compare(&[fate(true, &[])], &ME, 10, true), "{what}");
            assert!(n.told[&NEW].again, "{what}");
            // It is whole again.
            assert!(!News::open(d.path()).lost, "{what}");
        }
        // Unharmed, it counts: the cases above fail for their own reasons.
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join(FILE), &good).unwrap();
        let mut n = News::open(d.path());
        assert!(!n.lost && !n.compare(&[fate(true, &[])], &ME, 10, false));
    }

    #[test]
    fn if_it_cant_be_saved_the_next_start_tells_again() {
        let d = tempfile::tempdir().unwrap();
        // Something else in its place, which can't be replaced.
        std::fs::create_dir_all(d.path().join(FILE).join("x")).unwrap();
        let mut n = News::open(d.path());
        assert!(n.compare(&[fate(true, &[])], &ME, 9, true));
        assert!(!n.compare(&[fate(true, &[])], &ME, 10, false), "once a run");
        let mut n = News::open(d.path());
        assert!(n.compare(&[fate(true, &[])], &ME, 11, true));
    }

    #[test]
    fn a_time_far_from_when_it_was_learned_is_only_a_claim() {
        let day = FAR_APART;
        assert_eq!(times(10 * day, 10 * day - 5), (10 * day - 5, None));
        assert_eq!(times(10 * day, 3 * day), (10 * day, Some(3 * day)));
        // A clock in the future as well.
        assert_eq!(times(10 * day, 12 * day), (10 * day, Some(12 * day)));
        assert_eq!(times(10 * day, u64::MAX), (10 * day, Some(u64::MAX)));
    }
}
