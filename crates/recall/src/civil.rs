//! Minimal civil date and timestamp arithmetic for the Orion fixture.
//!
//! Two clocks matter and are kept separate:
//!
//! - the **UTC instant**, real elapsed time, used for 24-hour periods;
//! - the **local wall clock**, the caller's civil time, used for local
//!   calendar-day counting.
//!
//! A daylight-saving transition makes them disagree in both directions. The
//! fixture supplies fixed offsets (`-05:00` / `-04:00`) explicitly instead of
//! guessing a timezone from a database.

use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct CivilDate {
    pub year: i32,
    pub month: u32,
    pub day: u32,
}

impl CivilDate {
    pub const fn new(year: i32, month: u32, day: u32) -> Self {
        Self { year, month, day }
    }

    pub fn is_leap_year(year: i32) -> bool {
        (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
    }

    pub fn days_in_month(self) -> u32 {
        match self.month {
            1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
            4 | 6 | 9 | 11 => 30,
            2 if Self::is_leap_year(self.year) => 29,
            2 => 28,
            _ => 0,
        }
    }

    pub fn is_valid(self) -> bool {
        (1..=12).contains(&self.month) && self.day >= 1 && self.day <= self.days_in_month()
    }
}

impl fmt::Display for CivilDate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }
}

/// One timestamp seen from both clocks: the UTC instant and the local wall
/// clock reading, both as minutes since the epoch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalStamp {
    utc_minutes: i64,
    wall_minutes: i64,
}

impl LocalStamp {
    /// Build from a civil date, time of day and UTC offset in minutes.
    pub fn parse(date: CivilDate, hour: u32, minute: u32, offset_minutes: i32) -> Option<Self> {
        if !date.is_valid() || hour > 23 || minute > 59 {
            return None;
        }
        let wall = date_to_epoch_minutes(date) + i64::from(hour) * 60 + i64::from(minute);
        Some(Self {
            utc_minutes: wall - i64::from(offset_minutes),
            wall_minutes: wall,
        })
    }

    pub fn utc_minutes(self) -> i64 {
        self.utc_minutes
    }

    pub fn wall_minutes(self) -> i64 {
        self.wall_minutes
    }

    pub fn wall_date(self) -> CivilDate {
        epoch_minutes_to_date(self.wall_minutes)
    }
}

/// Days since 1970-01-01 for a civil date (proleptic Gregorian).
pub fn days_from_civil(date: CivilDate) -> i64 {
    let year = i64::from(if date.month <= 2 {
        date.year - 1
    } else {
        date.year
    });
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let month = i64::from(date.month);
    let day = i64::from(date.day);
    let day_of_year = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

pub fn date_to_epoch_minutes(date: CivilDate) -> i64 {
    days_from_civil(date) * 24 * 60
}

pub fn epoch_minutes_to_date(minutes: i64) -> CivilDate {
    let days = minutes.div_euclid(24 * 60);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let mp = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    CivilDate::new(
        (year + i64::from(month <= 2)) as i32,
        month as u32,
        day as u32,
    )
}

/// Completed local calendar days: how many times the local wall clock has
/// passed the start's time of day on a later date. A spring-forward day still
/// counts as one local day even though only 23 real hours elapsed.
pub fn completed_local_days(start: LocalStamp, end: LocalStamp) -> u32 {
    let diff = end.wall_minutes() - start.wall_minutes();
    if diff <= 0 {
        0
    } else {
        (diff / (24 * 60)) as u32
    }
}

/// Completed 24-hour periods: real elapsed time on the UTC clock. A
/// fall-back day can complete a period while the local clock has not.
pub fn completed_24h_periods(start: LocalStamp, end: LocalStamp) -> u32 {
    let diff = end.utc_minutes() - start.utc_minutes();
    if diff <= 0 {
        0
    } else {
        (diff / (24 * 60)) as u32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stamp(date: CivilDate, hour: u32, minute: u32, offset: i32) -> LocalStamp {
        LocalStamp::parse(date, hour, minute, offset).expect("valid fixture stamp")
    }

    const EST: i32 = -5 * 60;
    const EDT: i32 = -4 * 60;

    #[test]
    fn leap_years_follow_gregorian_rule() {
        assert!(CivilDate::is_leap_year(2024));
        assert!(CivilDate::is_leap_year(2000));
        assert!(!CivilDate::is_leap_year(1900));
        assert!(!CivilDate::is_leap_year(2023));
    }

    #[test]
    fn civil_conversion_round_trips() {
        let dates = [
            CivilDate::new(1970, 1, 1),
            CivilDate::new(2023, 6, 29),
            CivilDate::new(2024, 3, 10),
            CivilDate::new(2024, 11, 3),
            CivilDate::new(2100, 2, 28),
        ];
        for date in dates {
            let minutes = date_to_epoch_minutes(date);
            assert_eq!(epoch_minutes_to_date(minutes), date);
        }
    }

    #[test]
    fn invalid_dates_are_rejected() {
        assert!(LocalStamp::parse(CivilDate::new(2024, 2, 30), 0, 0, 0).is_none());
        assert!(LocalStamp::parse(CivilDate::new(2024, 2, 29), 24, 0, 0).is_none());
        assert!(LocalStamp::parse(CivilDate::new(2024, 13, 1), 0, 0, 0).is_none());
    }

    #[test]
    fn spring_forward_is_one_local_day_but_zero_periods() {
        let start = stamp(CivilDate::new(2024, 3, 9), 12, 0, EST);
        let end = stamp(CivilDate::new(2024, 3, 10), 12, 0, EDT);
        assert_eq!(completed_local_days(start, end), 1);
        assert_eq!(completed_24h_periods(start, end), 0);
    }

    #[test]
    fn fall_back_is_one_period_but_zero_local_days() {
        let start = stamp(CivilDate::new(2024, 11, 2), 12, 0, EDT);
        let end = stamp(CivilDate::new(2024, 11, 3), 11, 30, EST);
        assert_eq!(completed_local_days(start, end), 0);
        assert_eq!(completed_24h_periods(start, end), 1);
    }

    #[test]
    fn ordinary_day_agrees() {
        let start = stamp(CivilDate::new(2024, 2, 1), 12, 0, EST);
        let end = stamp(CivilDate::new(2024, 2, 2), 12, 0, EST);
        assert_eq!(completed_local_days(start, end), 1);
        assert_eq!(completed_24h_periods(start, end), 1);
    }

    #[test]
    fn reversed_range_is_zero() {
        let start = stamp(CivilDate::new(2024, 2, 2), 12, 0, EST);
        let end = stamp(CivilDate::new(2024, 2, 1), 12, 0, EST);
        assert_eq!(completed_local_days(start, end), 0);
        assert_eq!(completed_24h_periods(start, end), 0);
    }
}
