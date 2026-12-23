//! When a job is due: daily, weekly, or some days after Microsoft's patch day (the second Tuesday).
//! Times are the server's local time.

use std::cell::OnceCell;

use rusqlite::Connection;
use serde::{Deserialize, Serialize};

const DAY: i64 = 86_400;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Every {
    Daily,
    Weekly,
    PatchDay,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Schedule {
    pub enabled: bool,
    pub every: Every,
    /// 0 is Monday.
    #[serde(default)]
    pub weekday: u8,
    /// Days after patch day.
    #[serde(default)]
    pub days: u8,
    /// `HH:MM`.
    pub time: String,
    /// Wait until no deployment runs and nobody holds the share lock.
    #[serde(default)]
    pub idle: bool,
    /// Start at once what was due while the server did not run.
    #[serde(default)]
    pub catch_up: bool,
}

impl Schedule {
    #[cfg(test)]
    pub fn off() -> Self {
        Schedule {
            enabled: false,
            every: Every::Daily,
            weekday: 0,
            days: 0,
            time: String::new(),
            idle: true,
            catch_up: true,
        }
    }

    /// Seconds after midnight.
    fn second(&self) -> Option<i64> {
        let (hour, minute) = self.time.split_once(':')?;
        let number = |text: &str, max: i64| {
            let digits = text.len() == 2 && text.bytes().all(|b| b.is_ascii_digit());
            text.parse::<i64>().ok().filter(|n| digits && *n < max)
        };
        Some(number(hour, 24)? * 3600 + number(minute, 60)? * 60)
    }

    pub fn check(&self) -> Result<(), String> {
        if self.second().is_none() {
            return Err("The time must look like 02:30".into());
        }
        if self.weekday > 6 {
            return Err("The weekday must be 0 (Monday) to 6 (Sunday)".into());
        }
        if self.days > 27 {
            return Err("At most 27 days after patch day".into());
        }
        Ok(())
    }

    fn on(&self, day: i64) -> bool {
        match self.every {
            Every::Daily => true,
            Every::Weekly => weekday(day) == i64::from(self.weekday),
            Every::PatchDay => {
                let patch = day - i64::from(self.days);
                weekday(patch) == 1 && (8..=14).contains(&day_of_month(patch))
            }
        }
    }

    /// The first time after `after` (Unix seconds). `None` when it is off.
    pub fn next(&self, after: u64, zone: &dyn Zone) -> Option<u64> {
        let second = self.second().filter(|_| self.enabled)?;
        let after = i64::try_from(after).ok()?;
        let today = zone.local(after)?.div_euclid(DAY);
        // Two patch days are at most five weeks apart.
        (today..=today + 63)
            .filter(|day| self.on(*day))
            .filter_map(|day| zone.utc(day * DAY + second))
            .find(|time| *time > after)
            .and_then(|time| u64::try_from(time).ok())
    }
}

/// 0 is Monday. 1970-01-01 was a Thursday.
fn weekday(day: i64) -> i64 {
    (day + 3).rem_euclid(7)
}

/// Howard Hinnant's civil_from_days.
fn day_of_month(day: i64) -> i64 {
    let doe = (day + 719_468).rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    doy - (153 * mp + 2) / 5 + 1
}

/// Between Unix seconds and the local wall clock, counted in seconds as if it were UTC.
pub(crate) trait Zone {
    fn local(&self, utc: i64) -> Option<i64>;
    fn utc(&self, local: i64) -> Option<i64>;
}

/// The time zone of this computer, summer time included. SQLite asks the operating system for it.
pub(crate) struct Here;

fn ask<T: rusqlite::types::FromSql>(sql: &str, value: i64) -> Option<T> {
    thread_local! {
        static CLOCK: OnceCell<Option<Connection>> = const { OnceCell::new() };
    }
    CLOCK.with(|clock| {
        let db = clock.get_or_init(|| Connection::open_in_memory().ok()).as_ref()?;
        db.query_row(sql, [value], |row| row.get(0)).ok()
    })
}

impl Zone for Here {
    fn local(&self, utc: i64) -> Option<i64> {
        ask(
            "SELECT CAST(strftime('%s', ?1, 'unixepoch', 'localtime') AS INTEGER)",
            utc,
        )
    }
    fn utc(&self, local: i64) -> Option<i64> {
        ask("SELECT CAST(strftime('%s', ?1, 'unixepoch', 'utc') AS INTEGER)", local)
    }
}

/// `2026-12-23 02:00:05` in local time, for logs.
pub(crate) fn clock(utc: u64) -> String {
    ask(
        "SELECT strftime('%Y-%m-%d %H:%M:%S', ?1, 'unixepoch', 'localtime')",
        utc as i64,
    )
    .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// UTC+1, and UTC+2 from day 100 on.
    struct Fake;
    impl Zone for Fake {
        fn local(&self, utc: i64) -> Option<i64> {
            Some(utc + if utc < 100 * DAY { 3600 } else { 7200 })
        }
        fn utc(&self, local: i64) -> Option<i64> {
            Some(local - if local < 100 * DAY + 3600 { 3600 } else { 7200 })
        }
    }

    fn at(day: i64, time: i64) -> u64 {
        (day * DAY + time) as u64
    }

    fn schedule(every: Every, time: &str) -> Schedule {
        Schedule {
            enabled: true,
            every,
            time: time.into(),
            ..Schedule::off()
        }
    }

    #[test]
    fn daily_and_weekly_follow_the_local_clock() {
        let daily = schedule(Every::Daily, "02:00");
        assert_eq!(daily.next(at(10, 0), &Fake), Some(at(10, 3600)));
        assert_eq!(daily.next(at(10, 3600), &Fake), Some(at(11, 3600)), "never twice");
        assert_eq!(daily.next(at(99, 3600), &Fake), Some(at(100, 0)), "summer time began");
        // Day 4 was a Monday.
        let weekly = Schedule {
            weekday: 6,
            ..schedule(Every::Weekly, "00:30")
        };
        assert_eq!(weekly.next(at(4, 0), &Fake), Some(at(9, 23 * 3600 + 1800)));
        let off = Schedule {
            enabled: false,
            ..daily
        };
        assert_eq!(off.next(0, &Fake), None);
    }

    #[test]
    fn patch_day_is_the_second_tuesday_plus_days() {
        // 2026-12-08 is the second Tuesday, 2026-12-01 the first; day 20795 is 2026-12-08.
        let patch = 20_795;
        assert_eq!((weekday(patch), day_of_month(patch)), (1, 8));
        let mut plan = schedule(Every::PatchDay, "03:00");
        assert_eq!(plan.next(at(patch - 7, 0), &Fake), Some(at(patch, 3600)));
        assert_eq!(
            plan.next(at(patch, 3600), &Fake),
            Some(at(patch + 35, 3600)),
            "2027-01-12"
        );
        plan.days = 27;
        assert_eq!(
            plan.next(at(patch + 1, 0), &Fake),
            Some(at(patch + 27, 3600)),
            "2027-01-04"
        );
    }

    #[test]
    fn only_a_possible_schedule_is_taken() {
        assert!(schedule(Every::Daily, "23:59").check().is_ok());
        for time in ["", "24:00", "12:60", "1:00", "+1:00", "12:00:00", "ab:cd"] {
            assert!(schedule(Every::Daily, time).check().is_err(), "{time}");
        }
        let late = Schedule {
            days: 28,
            ..schedule(Every::PatchDay, "01:00")
        };
        assert!(late.check().is_err());
    }

    #[test]
    fn the_zone_of_this_computer_goes_both_ways() {
        let now = 1_798_070_400;
        let local = Here.local(now).unwrap();
        assert!((local - now).abs() <= 14 * 3600);
        assert_eq!(Here.utc(local), Some(now));
        assert_eq!(clock(now as u64).len(), 19);
    }
}
