//! Your own devices in a community (spike 15), and what happened to them
//! that you haven't answered yet (spike 16). The rules and the refusals are
//! in `pooch_core::devices` and `pooch_core::device_news`.

use pooch_core::device_news::{DeviceChanged, NamedDevice};
use pooch_core::devices::{MyDevice, OnPurpose};
use pooch_core::member::MemberCore;

use crate::types::{DeviceChange, DeviceInfo, DeviceNews, DeviceNewsItem, DeviceRef};
use crate::{ClientError, Community};

/// How many changes [`DeviceNews`] describes. A thief can add hundreds;
/// the rest are counted.
pub const NEWS_SHOWN: usize = 5;

/// The end of the year 9999. Another device's clock may claim anything, and
/// not everything that shows a time can take that.
pub(crate) const LAST_TIME: u64 = 253_402_300_799_000;

fn info(d: &MyDevice, all: &[MyDevice]) -> DeviceInfo {
    let by = d.added.map(|(by, _)| by);
    let added = d.added.map(|(_, ts)| ts);
    // Only worth telling if it is far from what the other clock says.
    let learned = d
        .learned
        .filter(|l| added.is_some_and(|a| pooch_core::device_news::far_apart(*l, a)));
    DeviceInfo {
        key: d.hex(),
        id: d.id.clone(),
        name: d.name.clone(),
        this_one: d.this,
        added_ts: added.map(|ts| ts.min(LAST_TIME)),
        added_by: all.iter().find(|o| Some(o.key) == by).map(|o| o.id.clone()),
        learned_ts: learned,
        recovered_ts: d.recovered.map(|ts| ts.min(LAST_TIME)),
        new: d.new,
        leaving: d.leaving,
    }
}

fn named(d: &NamedDevice) -> DeviceRef {
    DeviceRef {
        id: d.id.clone(),
        name: d.name.clone(),
        yours: d.yours,
        this_one: d.this,
    }
}

/// What is open in `core`, as [`Community::device_news`] tells it, for a
/// command that works with the core directly.
pub fn news(core: &MemberCore) -> DeviceNews {
    let all = core.device_news();
    let count = |what| all.iter().filter(|n| n.what == what).count();
    DeviceNews {
        added: count(DeviceChanged::Added),
        removed: count(DeviceChanged::Removed),
        added_and_removed: count(DeviceChanged::AddedAndRemoved),
        until: core.news_turn(),
        items: all
            .iter()
            .take(NEWS_SHOWN)
            .map(|n| DeviceNewsItem {
                device: named(&n.device),
                what: match n.what {
                    DeviceChanged::Added => DeviceChange::Added,
                    DeviceChanged::Removed => DeviceChange::Removed,
                    DeviceChanged::AddedAndRemoved => DeviceChange::AddedAndRemoved,
                },
                added_by: n.added_by.as_ref().map(named),
                removed_by: n.removed_by.as_ref().map(named),
                ts: n.when,
                claimed_ts: n.claimed.map(|ts| ts.min(LAST_TIME)),
                by_code: n.by_code,
                again: n.again,
            })
            .collect(),
    }
}

impl DeviceNews {
    /// How many changes there are.
    pub fn total(&self) -> usize {
        self.added + self.removed + self.added_and_removed
    }
}

impl Community {
    /// Your current devices here, first to last.
    pub async fn my_devices(&self) -> Result<Vec<DeviceInfo>, ClientError> {
        self.call(|a| {
            let all = a.s.core.my_devices();
            all.iter().map(|d| info(d, &all)).collect()
        })
        .await
    }

    /// Devices added to your account here, or removed from it, by another
    /// device of yours, that you haven't answered. This device alone keeps
    /// track of that.
    pub async fn device_news(&self) -> Result<DeviceNews, ClientError> {
        self.call(|a| news(&a.s.core)).await
    }

    /// You know about these changes ([`DeviceNews::until`]) and needn't be
    /// told again. Returns what is still open: something may have happened
    /// since.
    pub async fn answer_device_news(&self, until: u64) -> Result<DeviceNews, ClientError> {
        self.try_call(move |a| {
            a.s.core.answer_device_news(until)?;
            Ok(news(&a.s.core))
        })
        .await
    }

    /// The device of yours that `which` means: its name, or its ID or the
    /// start of it. One that could be two is never guessed.
    pub async fn find_device(&self, which: &str) -> Result<DeviceInfo, ClientError> {
        let which = which.to_string();
        self.try_call(move |a| {
            let d = a.s.core.find_device(&which)?;
            Ok(info(&d, &a.s.core.my_devices()))
        })
        .await
    }

    /// Removes one of your devices, given by [`DeviceInfo::key`]. The one
    /// you are using and your last one only with `this_device` and
    /// `last_device`.
    pub async fn remove_device(
        &self,
        key: &str,
        this_device: bool,
        last_device: bool,
    ) -> Result<(), ClientError> {
        let key = key.to_string();
        self.try_call(move |a| {
            let d = a.s.core.find_device(&key)?;
            let meant = OnPurpose {
                this_device,
                last_device,
            };
            a.s.core.remove_device(&d.key, meant)?;
            Ok(())
        })
        .await
    }
}
