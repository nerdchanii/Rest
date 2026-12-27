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

#![forbid(unsafe_code)]

mod cron;

use std::future::Future;
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use futures_util::FutureExt;
use tokio::sync::watch;
use tokio::task::JoinHandle;

use rest_rs_di::{Container, Injectable};
use rest_rs_error::Result;

pub use cron::Cron;

/// What a job's schedule says to do next.
enum Step {
    Sleep(Duration),
    Run,
    End,
}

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
        let mut slept = false;
        let wait = move || {
            slept = !slept;
            if slept {
                Step::Sleep(interval)
            } else {
                Step::Run
            }
        };
        self.run(name, wait, job);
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
        // The wall clock and the timer's clock drift apart (clock
        // adjustments, a suspended machine), so the wait is a series of
        // short sleeps, each followed by a fresh look at the wall clock.
        // Waking early then never runs the job early, or twice.
        const LONGEST_SLEEP: Duration = Duration::from_secs(60);
        let mut target: Option<u64> = None;
        let wait = move || {
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default();
            let due = match target {
                Some(due) => due,
                None => match cron.next_after(now.as_secs()) {
                    Some(due) => *target.insert(due),
                    None => return Step::End,
                },
            };
            let left = Duration::from_secs(due).saturating_sub(now);
            if left.is_zero() {
                target = None;
                Step::Run
            } else {
                Step::Sleep(left.min(LONGEST_SLEEP))
            }
        };
        self.run(name, wait, job);
    }

    /// Do what `wait` says, over and over: sleep, run the job, or stop.
    fn run<W, F, Fut, E>(&self, name: &'static str, mut wait: W, job: F)
    where
        W: FnMut() -> Step + Send + 'static,
        F: Fn() -> Fut + Send + Sync + 'static,
        Fut: Future<Output = std::result::Result<(), E>> + Send + 'static,
        E: std::fmt::Debug,
    {
        let mut stop = self.stop.subscribe();
        let handle = tokio::spawn(async move {
            loop {
                match wait() {
                    Step::Run => {}
                    Step::Sleep(delay) => {
                        tokio::select! {
                            _ = tokio::time::sleep(delay) => continue,
                            _ = stop.wait_for(|stopped| *stopped) => return,
                        }
                    }
                    Step::End => {
                        tracing::warn!(
                            job = name,
                            "the schedule has no further run; the job stops"
                        );
                        return;
                    }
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
