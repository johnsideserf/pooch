//! How much time has passed, from a clock that may be wrong for a while.
//!
//! What a device keeps for some days (old states of groups, secrets of
//! branches that lost) must not go too early because the computer's clock
//! was wrong for a moment, nor stay much longer. A computer with an empty
//! battery starts years behind, or ahead, and is put right by the network a
//! little later. So ages aren't measured with the clock itself but with a
//! count that follows it:
//!
//! - **The clock goes back:** it was ahead before, or it is behind now, and
//!   nobody can tell which. The count goes on from where it was. When the
//!   clock comes to where it had been, it was behind, and the count is what
//!   it would be without that.
//! - **The clock leaps ahead:** the computer was off or asleep, or the clock
//!   is wrong now. The count goes with it, but nothing is deleted because
//!   of the leap ([`Clock::sure`]) until the clock has kept to it for
//!   [`BELIEVED_AFTER_MS`]. If it goes back before that, the leap is
//!   forgotten.

use pooch_wire::WireError;
use pooch_wire::codec::{Dec, Enc};

/// How long a clock has to keep to a leap ahead, and how far it has to go at
/// once for that to be a leap.
const BELIEVED_AFTER_MS: u64 = 10 * 60_000;

/// From how many points the clock may have gone back that are remembered.
const POINTS: usize = 8;

/// From when on what is saved is too old, although nothing else changed. (A
/// jump of the clock that is further than that is saved at once.)
const SAVE_EVERY_MS: u64 = 3_600_000;

/// The count (ms). It starts with what the clock says.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Clock {
    count: u64,
    /// What the clock said last.
    last: u64,
    /// The points from which the clock went back, with the count there: the
    /// furthest first.
    back: Vec<(u64, u64)>,
    /// How it was before the clock leapt ahead, and what the clock said
    /// right after that.
    leap: Option<(Box<Clock>, u64)>,
}

impl Clock {
    /// The clock says `now`.
    pub(crate) fn tell(&mut self, now: u64) {
        if self.last == 0 {
            (self.count, self.last) = (now, now);
            return;
        }
        if let Some((before, since)) = self.leap.take() {
            if now < since {
                *self = *before;
            } else if now - since < BELIEVED_AFTER_MS {
                self.leap = Some((before, since));
            }
        }
        if now < self.last {
            if self.back.len() == POINTS {
                self.back.remove(0);
            }
            self.back.push((self.last, self.count));
            // (What is kept from now on is newer than what was before.)
            self.count += 1;
            self.last = now;
            return;
        }
        let before = self.clone();
        self.count = self.count.saturating_add(now - self.last);
        while let Some((last, count)) = self.back.last().copied()
            && now >= last
        {
            let without = count.saturating_add(now - last);
            self.count = self.count.min(without.max(before.count));
            self.back.pop();
        }
        self.last = now;
        if self.count - before.count > BELIEVED_AFTER_MS {
            self.leap = Some((Box::new(before), now));
        }
    }

    /// The count, by which everything is dated.
    pub(crate) fn count(&self) -> u64 {
        self.count
    }

    /// The count by which things are deleted: without a leap that may still
    /// turn out to be wrong.
    pub(crate) fn sure(&self) -> u64 {
        self.leap.as_ref().map_or(self.count, |(b, _)| b.count)
    }

    /// Whether `saved`, which is on the disk, is too old to go on from.
    pub(crate) fn outdates(&self, saved: &Clock) -> bool {
        self.last.abs_diff(saved.last) >= SAVE_EVERY_MS
    }

    pub(crate) fn encode(&self, e: &mut Enc) {
        e.array(4).u64(self.count).u64(self.last);
        e.list(&self.back, |e, (last, count)| {
            e.array(2).u64(*last).u64(*count);
        });
        e.opt(&self.leap, |e, (before, since)| {
            e.array(2).u64(*since);
            before.encode(e);
        });
    }

    pub(crate) fn decode(d: &mut Dec<'_>) -> Result<Clock, WireError> {
        let (count, last, back) = Clock::decode_plain(d)?;
        let leap = d.opt(|d| {
            d.array_of(2)?;
            let since = d.u64()?;
            let (count, last, back) = Clock::decode_plain(d)?;
            // (There is one leap at a time.)
            d.opt(|_| Err::<(), _>(WireError::Shape("a leap in a leap".into())))?;
            let before = Clock {
                count,
                last,
                back,
                leap: None,
            };
            Ok((Box::new(before), since))
        })?;
        Ok(Clock {
            count,
            last,
            back,
            leap,
        })
    }

    #[allow(clippy::type_complexity)]
    fn decode_plain(d: &mut Dec<'_>) -> Result<(u64, u64, Vec<(u64, u64)>), WireError> {
        d.array_of(4)?;
        let (count, last) = (d.u64()?, d.u64()?);
        let back = d.list(|d| {
            d.array_of(2)?;
            Ok((d.u64()?, d.u64()?))
        })?;
        Ok((count, last, back))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_800_000_000_000;
    const YEAR: u64 = 365 * 24 * 3_600_000;
    const HOUR: u64 = 3_600_000;

    fn told(says: &[u64]) -> Clock {
        let mut c = Clock::default();
        for now in says {
            c.tell(*now);
            // Saved and loaded at any time, it is the same.
            let mut e = Enc::new();
            c.encode(&mut e);
            let bytes = e.into_bytes();
            let mut d = Dec::new(&bytes);
            assert_eq!(Clock::decode(&mut d).unwrap(), c);
            d.finish().unwrap();
        }
        c
    }

    #[test]
    fn a_clock_that_is_right_is_followed() {
        let c = told(&[NOW, NOW + 50, NOW + 100]);
        assert_eq!((c.count(), c.sure()), (NOW + 100, NOW + 100));
        // The computer was off for a day.
        let c = told(&[NOW, NOW + 24 * HOUR]);
        assert_eq!((c.count(), c.sure()), (NOW + 24 * HOUR, NOW));
        let c = told(&[NOW, NOW + 24 * HOUR, NOW + 25 * HOUR - 1]);
        assert_ne!(c.sure(), NOW);
    }

    #[test]
    fn a_time_that_was_wrong_leaves_nothing_behind() {
        for wrong in [
            &[NOW - YEAR][..],
            &[NOW + YEAR],
            &[NOW - YEAR, NOW - YEAR + 5 * HOUR],
            &[NOW + YEAR, NOW - YEAR, NOW + 2 * YEAR, NOW - 3 * YEAR],
            &[NOW - YEAR, NOW + YEAR, NOW - YEAR, NOW - 2 * YEAR],
        ] {
            let says = [&[NOW], wrong, &[NOW + 6 * HOUR, NOW + 7 * HOUR]].concat();
            let c = told(&says);
            let off = c.count().abs_diff(NOW + 7 * HOUR);
            assert!(off < 10, "{wrong:?}: {off}");
        }
    }

    /// It was ahead for long, so that was believed. From when it is right,
    /// the count goes on at the usual pace.
    #[test]
    fn after_a_clock_that_was_ahead_time_passes_as_usual() {
        let min = 60_000;
        let ahead = [NOW, NOW + YEAR, NOW + YEAR + 9 * min, NOW + YEAR + 18 * min];
        let then = told(&ahead).count();
        let c = told(&[&ahead[..], &[NOW, NOW + 72 * HOUR]].concat());
        assert_eq!(c.count(), then + 1 + 72 * HOUR);
        // Also when it is behind for a while later.
        let later = [NOW + HOUR, NOW - YEAR, NOW - YEAR + HOUR, NOW + 72 * HOUR];
        let c = told(&[&ahead[..], &[NOW], &later].concat());
        assert_eq!(c.count(), then + 1 + 72 * HOUR);
    }

    /// However often it goes back, no more than a few points are kept.
    #[test]
    fn it_does_not_grow() {
        let mut c = Clock::default();
        for i in 0..1000 {
            c.tell(NOW - i * HOUR);
        }
        assert_eq!(c.back.len(), POINTS);
        assert!(c.count() >= NOW && c.count() <= NOW + 1000);
    }
}
