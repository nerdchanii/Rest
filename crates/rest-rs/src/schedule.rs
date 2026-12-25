//! Background jobs that run on an interval.
//!
//! Make the [`Scheduler`] a provider, start jobs in `on_start` and stop them
//! in `on_shutdown`:
//!
//! ```
//! use std::sync::Arc;
//! use std::time::Duration;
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
//! * the first run happens one interval after the job is added
//! * a job never overlaps itself: a slow run delays the next one
//! * an `Err` or a panic is logged and the job keeps its schedule
//! * jobs run in this process only: with several instances, each runs its own copy

use std::future::Future;
use std::sync::Mutex;
use std::time::Duration;

use futures_util::FutureExt;
use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::{Container, Injectable, Result};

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
        let mut stop = self.stop.subscribe();
        let handle = tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = tokio::time::sleep(interval) => {}
                    _ = stop.wait_for(|stopped| *stopped) => return,
                }
                // A run in progress is allowed to finish during shutdown.
                match std::panic::AssertUnwindSafe(job()).catch_unwind().await {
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

    /// Stop scheduling and wait for runs in progress to finish.
    pub async fn shutdown(&self) {
        self.stop.send_replace(true);
        let jobs = std::mem::take(
            &mut *self
                .jobs
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()),
        );
        for job in jobs {
            let _ = job.await;
        }
    }
}

impl<M: 'static> Injectable<M> for Scheduler {
    async fn build(_container: &mut Container) -> Result<Self> {
        Ok(Self::new())
    }
}
