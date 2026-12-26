//! Background jobs that run on an interval or on a cron schedule.
//!
//! Make the [`Scheduler`] a provider, start jobs in `on_start` and stop them
//! in `on_shutdown`:
//!
//! ```
//! use std::sync::Arc;
//! use std::time::{Duration, SystemTime, UNIX_EPOCH};
//! use rest_rs::prelude::*;
//! use rest_rs::schedule::Scheduler;
//!
//! #[injectable]
//! pub struct Sessions;
//!
//! impl Sessions {
//!     async fn delete_expired(&self) -> Result<()> {
//!         Ok(())
//!     }
//! }
//!
//! #[injectable]
//! pub struct Jobs {
//!     scheduler: Arc<Scheduler>,
//!     sessions: Arc<Sessions>,
//! }
//!
//! impl Lifecycle for Jobs {
//!     async fn on_start(&self) -> Result<()> {
//!         let sessions = self.sessions.clone();
//!         self.scheduler.every("delete expired sessions", Duration::from_secs(600), move || {
//!             let sessions = sessions.clone();
//!             async move { sessions.delete_expired().await }
//!         });
//!         Ok(())
//!     }
//!
//!     async fn on_shutdown(&self) {
//!         self.scheduler.shutdown().await;
//!     }
//! }
//!
//! #[module(providers(Scheduler, Sessions, Jobs), lifecycle(Jobs))]
//! pub struct JobsModule;
//! ```
//!
//! For a time of day, use a cron expression (minute, hour, day of month,
//! month, day of week; evaluated in UTC unless an offset is given):
//!
//! ```
//! # use rest_rs::schedule::{Cron, Scheduler};
//! # async fn demo(scheduler: &Scheduler) -> rest_rs::Result<()> {
//! // Every day at 03:00 UTC.
//! scheduler.cron("nightly report", "0 3 * * *", || async { Ok::<_, rest_rs::Error>(()) })?;
//! // Weekdays at 09:30 in UTC+9.
//! let weekdays = Cron::parse("30 9 * * 1-5")?.utc_offset_minutes(9 * 60);
//! scheduler.schedule("standup reminder", weekdays, || async { Ok::<_, rest_rs::Error>(()) });
//! # Ok(())
//! # }
//! ```
//!
//! * the first run happens one interval after the job is added
//! * a job never overlaps itself: a slow run delays the next one
//! * an `Err` or a panic is logged and the job keeps its schedule
//! * jobs run in this process only: with several instances, each runs its own copy

use std::future::Future;
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use futures_util::FutureExt;
use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::{Container, Error, Injectable, Result};

/// Runs jobs on an interval until [`Scheduler::shutdown`].
pub struct Scheduler {
    stop: watch::Sender<bool>,
    jobs: Mutex<Vec<JoinHandle<()>>>,
}

impl Default for Scheduler {
    fn default() -> Self {
        Self {
            stop: watch::channel(false).0,
            jobs: Mutex::new(Vec::new()),
        }
    }
}

impl Scheduler {
    pub fn new() -> Self {
        Self::default()
    }

    /// Run `job` every `interval`, measured from the end of one run to the
    /// start of the next. `name` appears in the logs.
    pub fn every<F, Fut, E>(&self, name: &'static str, interval: Duration, job: F)
    where
        F: Fn() -> Fut + Send + Sync + 'static,
        Fut: Future<Output = std::result::Result<(), E>> + Send + 'static,
        E: std::fmt::Debug,
    {
        self.run(name, move || Some(interval), job);
    }

    /// Run `job` at the times a cron expression names, in UTC.
    /// A malformed expression is an error.
    pub fn cron<F, Fut, E>(&self, name: &'static str, expression: &str, job: F) -> Result<()>
    where
        F: Fn() -> Fut + Send + Sync + 'static,
        Fut: Future<Output = std::result::Result<(), E>> + Send + 'static,
        E: std::fmt::Debug,
    {
        self.schedule(name, Cron::parse(expression)?, job);
        Ok(())
    }

    /// Run `job` at the times `cron` names.
    ///
    /// A run that is still going when the next time arrives makes that time
    /// be skipped, as does the process being down: missed runs are not made up.
    pub fn schedule<F, Fut, E>(&self, name: &'static str, cron: Cron, job: F)
    where
        F: Fn() -> Fut + Send + Sync + 'static,
        Fut: Future<Output = std::result::Result<(), E>> + Send + 'static,
        E: std::fmt::Debug,
    {
        let wait = move || {
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default();
            let next = cron.next_after(now.as_secs())?;
            Some(Duration::from_secs(next).saturating_sub(now))
        };
        self.run(name, wait, job);
    }

    /// Sleep for what `wait` says, run the job, repeat. `None` ends the job.
    fn run<W, F, Fut, E>(&self, name: &'static str, wait: W, job: F)
    where
        W: Fn() -> Option<Duration> + Send + 'static,
        F: Fn() -> Fut + Send + Sync + 'static,
        Fut: Future<Output = std::result::Result<(), E>> + Send + 'static,
        E: std::fmt::Debug,
    {
        let mut stop = self.stop.subscribe();
        let handle = tokio::spawn(async move {
            loop {
                let Some(delay) = wait() else {
                    tracing::warn!(job = name, "the schedule has no further run; the job stops");
                    return;
                };
                tokio::select! {
                    _ = tokio::time::sleep(delay) => {}
                    _ = stop.wait_for(|stopped| *stopped) => return,
                }
                // A run in progress is allowed to finish during shutdown.
                // `job()` is called inside the guarded future, so a panic
                // while creating the run is caught like one during it.
                match std::panic::AssertUnwindSafe(async { job().await })
                    .catch_unwind()
                    .await
                {
                    Ok(Ok(())) => tracing::debug!(job = name, "job finished"),
                    Ok(Err(error)) => tracing::error!(job = name, error = ?error, "job failed"),
                    Err(_) => tracing::error!(job = name, "job panicked"),
                }
                if *stop.borrow() {
                    return;
                }
            }
        });
        self.jobs
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(handle);
    }

    /// Stop scheduling and wait for runs in progress to finish, for at most
    /// 30 seconds; see [`Scheduler::shutdown_within`].
    pub async fn shutdown(&self) {
        self.shutdown_within(Duration::from_secs(30)).await;
    }

    /// Stop scheduling and wait up to `grace` for runs in progress. A run
    /// still going after that is aborted, so a stuck job cannot keep the
    /// process from exiting.
    pub async fn shutdown_within(&self, grace: Duration) {
        self.stop.send_replace(true);
        let jobs = std::mem::take(
            &mut *self
                .jobs
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()),
        );
        let deadline = tokio::time::Instant::now() + grace;
        for mut job in jobs {
            if tokio::time::timeout_at(deadline, &mut job).await.is_err() {
                tracing::warn!(
                    "a scheduled job did not finish within the shutdown grace period; aborting it"
                );
                job.abort();
            }
        }
    }
}

impl<M: 'static> Injectable<M> for Scheduler {
    async fn build(_container: &mut Container) -> Result<Self> {
        Ok(Self::new())
    }
}

/// A five-field cron expression: minute, hour, day of month, month, day of week.
///
/// | Field | Values |
/// |---|---|
/// | minute | `0`–`59` |
/// | hour | `0`–`23` |
/// | day of month | `1`–`31` |
/// | month | `1`–`12` |
/// | day of week | `0`–`7` (`0` and `7` are Sunday) |
///
/// Each field takes `*`, a number, a range `a-b`, a list `a,b,c`, and a step
/// `*/n` or `a-b/n`. As in standard cron, when both day fields are
/// restricted a day matches if either does. Names (`MON`, `JAN`) and
/// shortcuts (`@daily`) are not supported.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cron {
    minutes: u64,
    hours: u64,
    days: u64,
    months: u64,
    weekdays: u64,
    days_restricted: bool,
    weekdays_restricted: bool,
    offset_minutes: i64,
}

impl Cron {
    pub fn parse(expression: &str) -> Result<Self> {
        let invalid = |reason: String| {
            Error::internal(format!("invalid cron expression `{expression}`: {reason}"))
        };
        let fields: Vec<&str> = expression.split_whitespace().collect();
        let [minute, hour, day, month, weekday] = fields[..] else {
            return Err(invalid(format!(
                "expected 5 fields, found {}",
                fields.len()
            )));
        };
        let mut weekdays =
            field(weekday, 0, 7).map_err(|e| invalid(format!("day of week: {e}")))?;
        // 7 is another name for Sunday.
        if weekdays & (1 << 7) != 0 {
            weekdays = (weekdays | 1) & !(1 << 7);
        }
        Ok(Self {
            minutes: field(minute, 0, 59).map_err(|e| invalid(format!("minute: {e}")))?,
            hours: field(hour, 0, 23).map_err(|e| invalid(format!("hour: {e}")))?,
            days: field(day, 1, 31).map_err(|e| invalid(format!("day of month: {e}")))?,
            months: field(month, 1, 12).map_err(|e| invalid(format!("month: {e}")))?,
            weekdays,
            days_restricted: !day.starts_with('*'),
            weekdays_restricted: !weekday.starts_with('*'),
            offset_minutes: 0,
        })
    }

    /// Evaluate the expression in a fixed offset from UTC, e.g. `9 * 60`
    /// for UTC+9. Daylight saving time is not handled.
    pub fn utc_offset_minutes(mut self, minutes: i32) -> Self {
        self.offset_minutes = i64::from(minutes);
        self
    }

    /// The first matching time strictly after `unix_seconds`, as Unix
    /// seconds. `None` if nothing matches within eight years (for example
    /// `0 0 31 2 *`).
    pub fn next_after(&self, unix_seconds: u64) -> Option<u64> {
        let offset = self.offset_minutes * 60;
        let local = i64::try_from(unix_seconds).ok()? + offset;
        // The start of the next minute.
        let mut minute = local.div_euclid(60) + 1;
        let limit = minute + 8 * 366 * 24 * 60;
        while minute < limit {
            let day = minute.div_euclid(24 * 60);
            if !self.day_matches(day) {
                minute = (day + 1) * 24 * 60;
                continue;
            }
            let of_day = minute.rem_euclid(24 * 60);
            if self.hours & (1 << (of_day / 60)) == 0 {
                minute += 60 - of_day % 60;
                continue;
            }
            if self.minutes & (1 << (of_day % 60)) != 0 {
                return u64::try_from(minute * 60 - offset).ok();
            }
            minute += 1;
        }
        None
    }

    fn day_matches(&self, days_since_epoch: i64) -> bool {
        let (month, day) = month_and_day(days_since_epoch);
        if self.months & (1 << month) == 0 {
            return false;
        }
        // 1970-01-01 was a Thursday.
        let weekday = (days_since_epoch + 4).rem_euclid(7);
        let day_ok = self.days & (1 << day) != 0;
        let weekday_ok = self.weekdays & (1 << weekday) != 0;
        if self.days_restricted && self.weekdays_restricted {
            day_ok || weekday_ok
        } else {
            day_ok && weekday_ok
        }
    }
}

/// One cron field as a bit set of the values it allows.
fn field(text: &str, min: u32, max: u32) -> std::result::Result<u64, String> {
    let number = |part: &str| -> std::result::Result<u32, String> {
        let value: u32 = part
            .parse()
            .map_err(|_| format!("`{part}` is not a number"))?;
        if (min..=max).contains(&value) {
            Ok(value)
        } else {
            Err(format!("{value} is outside {min}-{max}"))
        }
    };
    let mut set = 0u64;
    for part in text.split(',') {
        let (range, step) = match part.split_once('/') {
            Some((range, step)) => {
                let step: u32 = step
                    .parse()
                    .map_err(|_| format!("`{step}` is not a step"))?;
                if step == 0 {
                    return Err("a step of 0 never advances".to_owned());
                }
                (range, step)
            }
            None => (part, 1),
        };
        let (from, to) = match range.split_once('-') {
            _ if range == "*" => (min, max),
            Some((from, to)) => (number(from)?, number(to)?),
            // `5/15` means "from 5, every 15".
            None if part.contains('/') => (number(range)?, max),
            None => {
                let value = number(range)?;
                (value, value)
            }
        };
        if from > to {
            return Err(format!("the range {from}-{to} is backwards"));
        }
        for value in (from..=to).step_by(step as usize) {
            set |= 1 << value;
        }
    }
    Ok(set)
}

/// The month (1–12) and day (1–31) of a day counted from 1970-01-01.
fn month_and_day(days_since_epoch: i64) -> (u32, u32) {
    // Howard Hinnant's `civil_from_days`.
    let z = days_since_epoch + 719_468;
    let day_of_era = z.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 {
        shifted_month + 3
    } else {
        shifted_month - 9
    };
    (month as u32, day as u32)
}

#[cfg(test)]
mod tests {
    use super::Cron;

    // 2026-03-10 (a Tuesday) 12:34:56 UTC.
    const NOW: u64 = 1_773_146_096;

    fn next(expression: &str) -> u64 {
        Cron::parse(expression).unwrap().next_after(NOW).unwrap() - NOW
    }

    #[test]
    fn finds_the_next_matching_minute() {
        assert_eq!(next("* * * * *"), 4);
        assert_eq!(next("*/15 * * * *"), 10 * 60 + 4);
        assert_eq!(next("0 * * * *"), 25 * 60 + 4);
        assert_eq!(
            next("34 12 * * *"),
            24 * 3600 - 56,
            "the current minute is already past"
        );
        assert_eq!(next("0 3 * * *"), 14 * 3600 + 25 * 60 + 4);
        assert_eq!(
            next("0 0 1 * *"),
            21 * 86_400 + 11 * 3600 + 25 * 60 + 4,
            "April 1st"
        );
        assert_eq!(
            next("0 0 * * 0"),
            4 * 86_400 + 11 * 3600 + 25 * 60 + 4,
            "Sunday the 15th"
        );
        assert_eq!(next("0 0 * * 7"), next("0 0 * * 0"));
        assert_eq!(next("0 9 * * 1-5"), 20 * 3600 + 25 * 60 + 4, "Wednesday");
        assert_eq!(next("5,35 12 * * *"), 4, "12:35 today");
        assert_eq!(next("20/20 12 * * *"), 5 * 60 + 4, "12:40 today");
    }

    #[test]
    fn day_of_month_or_day_of_week_when_both_are_given() {
        // The 13th, or any Friday: Friday the 13th comes first either way.
        assert_eq!(next("0 0 13 * 5"), 2 * 86_400 + 11 * 3600 + 25 * 60 + 4);
        // The 12th (Thursday) comes before the next Friday.
        assert_eq!(next("0 0 12 * 5"), 86_400 + 11 * 3600 + 25 * 60 + 4);
    }

    #[test]
    fn leap_days_and_offsets() {
        // Next February 29th is in 2028.
        let leap = Cron::parse("0 0 29 2 *").unwrap().next_after(NOW).unwrap();
        assert_eq!(leap, 1_835_395_200);
        // 09:00 in UTC+9 is 00:00 UTC.
        let tokyo = Cron::parse("0 9 * * *").unwrap().utc_offset_minutes(9 * 60);
        assert_eq!(
            tokyo.next_after(NOW).unwrap() - NOW,
            11 * 3600 + 25 * 60 + 4
        );
        assert_eq!(Cron::parse("0 0 31 2 *").unwrap().next_after(NOW), None);
    }

    #[test]
    fn malformed_expressions_say_what_is_wrong() {
        for (expression, reason) in [
            ("* * * *", "expected 5 fields, found 4"),
            ("60 * * * *", "minute: 60 is outside 0-59"),
            ("* 24 * * *", "hour: 24 is outside 0-23"),
            ("* * 0 * *", "day of month: 0 is outside 1-31"),
            ("* * * 13 *", "month: 13 is outside 1-12"),
            ("* * * * MON", "day of week: `MON` is not a number"),
            ("*/0 * * * *", "minute: a step of 0 never advances"),
            ("30-10 * * * *", "minute: the range 30-10 is backwards"),
        ] {
            let error = format!("{:?}", Cron::parse(expression).unwrap_err());
            assert!(error.contains(reason), "{expression}: {error}");
        }
    }
}
