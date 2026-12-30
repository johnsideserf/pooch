//! Due dates (spike 12): a day, without a time or a time zone.
//!
//! On the wire a due date is `due: uint`, milliseconds since the Unix
//! epoch. A day is sent as **00:00 UTC of that calendar date** and read by
//! cutting the number down to whole days. "5 January" is the same number
//! for everybody and reads as 5 January everywhere: a time zone is never
//! applied to it, neither when it is written nor when it is shown.
//!
//! An app formats the three numbers of the date in the reader's language.
//! It must not turn the milliseconds into a local time first: west of
//! Greenwich that gives the day before.

use std::fmt;

const DAY_MS: u64 = 86_400_000;
/// 31 December 9999, in days since 1 January 1970.
const LAST: u32 = 2_932_896;

/// A calendar date between 1970 and 9999.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Day(u32);

impl Day {
    /// The day a `due` on the wire means. `None` if it is past the year
    /// 9999, which no app offers: read it as "no date".
    pub fn from_wire(due: u64) -> Option<Day> {
        let days = u32::try_from(due / DAY_MS).ok()?;
        (days <= LAST).then_some(Day(days))
    }

    /// As it goes on the wire.
    pub fn to_wire(self) -> u64 {
        u64::from(self.0) * DAY_MS
    }

    /// The date, if there is such a day (no 30 February).
    pub fn from_ymd(year: u32, month: u32, day: u32) -> Option<Day> {
        if !(1970..=9999).contains(&year) || !(1..=12).contains(&month) || day == 0 {
            return None;
        }
        // Years start in March here, so the leap day comes last (Howard
        // Hinnant, "chrono-compatible low-level date algorithms").
        let y = if month <= 2 { year - 1 } else { year };
        let (era, of_era) = (y / 400, y % 400);
        let of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
        let days = era * 146_097 + of_era * 365 + of_era / 4 - of_era / 100 + of_year;
        let d = Day(days.checked_sub(719_468)?);
        (d.ymd() == (year, month, day)).then_some(d)
    }

    /// Year, month (1–12) and day of the month.
    pub fn ymd(self) -> (u32, u32, u32) {
        let z = self.0 + 719_468;
        let (era, doe) = (z / 146_097, z % 146_097);
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let month = if mp < 10 { mp + 3 } else { mp - 9 };
        let year = yoe + era * 400 + u32::from(month <= 2);
        (year, month, doy - (153 * mp + 2) / 5 + 1)
    }

    /// Reads `2027-01-05`, and nothing looser.
    pub fn parse(s: &str) -> Option<Day> {
        let s = s.trim();
        let mut parts = s.split('-');
        let mut number = |len: usize| {
            let p = parts.next()?;
            let ok = p.len() == len && p.bytes().all(|b| b.is_ascii_digit());
            ok.then(|| p.parse::<u32>().ok()).flatten()
        };
        let (y, m, d) = (number(4)?, number(2)?, number(2)?);
        if parts.next().is_some() {
            return None;
        }
        Day::from_ymd(y, m, d)
    }

    /// Over wherever anybody is, `now` being ms since the Unix epoch: the
    /// last place where it is still that day is 12 hours behind Greenwich.
    /// For places that don't know the reader's time zone.
    pub fn over_everywhere(self, now: u64) -> bool {
        now >= self.to_wire() + DAY_MS + DAY_MS / 2
    }
}

impl fmt::Display for Day {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (y, m, d) = self.ymd();
        write!(f, "{y:04}-{m:02}-{d:02}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_day_reads_back_as_itself() {
        let mut last = None;
        for n in 0..=LAST {
            let d = Day(n);
            let (y, m, day) = d.ymd();
            assert_eq!(Day::from_ymd(y, m, day), Some(d));
            assert!(last < Some((y, m, day)));
            last = Some((y, m, day));
        }
        assert_eq!(last, Some((9999, 12, 31)));
        assert_eq!(Day(0).to_string(), "1970-01-01");
    }

    #[test]
    fn dates_that_do_not_exist_are_refused() {
        for s in [
            "2027-02-29",
            "2027-13-01",
            "2027-00-10",
            "2027-04-31",
            "2100-02-29",
            "1969-12-31",
            "27-1-5",
            "2027-1-05",
            "2027-01-05-",
            "2027/01/05",
            "+027-01-05",
            "tomorrow",
            "",
        ] {
            assert_eq!(Day::parse(s), None, "{s}");
        }
        assert_eq!(Day::parse(" 2028-02-29 ").unwrap().ymd(), (2028, 2, 29));
        assert_eq!(Day::parse("2000-02-29").unwrap().ymd(), (2000, 2, 29));
    }

    #[test]
    fn a_due_date_keeps_its_day_across_time_zones() {
        let d = Day::parse("2027-01-05").unwrap();
        assert_eq!(d.to_wire(), 1_799_107_200_000);
        // Whatever time of that day another app puts in, it is that day.
        for ms in [0, 1, 11 * 3_600_000, DAY_MS - 1] {
            assert_eq!(Day::from_wire(d.to_wire() + ms), Some(d));
        }
        assert_ne!(Day::from_wire(d.to_wire() + DAY_MS), Some(d));
        assert_ne!(Day::from_wire(d.to_wire() - 1), Some(d));
    }

    #[test]
    fn a_nonsense_date_is_no_date() {
        assert_eq!(Day::from_wire(u64::MAX), None);
        assert_eq!(Day::from_wire(Day(LAST).to_wire() + DAY_MS), None);
        assert!(Day::from_wire(Day(LAST).to_wire()).is_some());
    }

    #[test]
    fn overdue_only_once_the_day_is_over_everywhere() {
        let d = Day::parse("2027-01-05").unwrap();
        let noon_next = d.to_wire() + DAY_MS + DAY_MS / 2;
        assert!(!d.over_everywhere(d.to_wire()));
        assert!(!d.over_everywhere(noon_next - 1));
        assert!(d.over_everywhere(noon_next));
    }
}
