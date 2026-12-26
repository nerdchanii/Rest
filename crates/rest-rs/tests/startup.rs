//! What happens when startup fails half way.

use std::sync::Mutex;
use std::time::Duration;

use rest_rs::prelude::*;
use rest_rs::schedule::Scheduler;

static EVENTS: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());

#[injectable]
pub struct Pool;

impl Lifecycle for Pool {
    async fn on_start(&self) -> Result<()> {
        EVENTS.lock().unwrap().push("pool opened");
        Ok(())
    }

    async fn on_shutdown(&self) {
        EVENTS.lock().unwrap().push("pool closed");
    }
}

#[injectable]
pub struct Broken;

impl Lifecycle for Broken {
    async fn on_start(&self) -> Result<()> {
        Err(Error::internal("cannot reach the broker"))
    }

    async fn on_shutdown(&self) {
        EVENTS.lock().unwrap().push("broken closed");
    }
}

#[module(providers(Pool, Broken), lifecycle(Pool, Broken))]
pub struct AppModule;

#[tokio::test]
async fn providers_that_started_are_shut_down_when_a_later_one_fails() {
    let error = Application::create::<AppModule>()
        .await
        .err()
        .expect("startup must fail");
    assert!(
        format!("{error:?}").contains("cannot reach the broker"),
        "{error:?}"
    );
    // The one that failed never started, so it is not shut down.
    assert_eq!(*EVENTS.lock().unwrap(), ["pool opened", "pool closed"]);
}

#[tokio::test(start_paused = true)]
async fn a_job_that_panics_before_its_first_await_keeps_its_schedule() {
    use std::sync::atomic::{AtomicU32, Ordering};
    static RUNS: AtomicU32 = AtomicU32::new(0);

    fn job() -> std::future::Ready<Result<()>> {
        if RUNS.fetch_add(1, Ordering::SeqCst) == 0 {
            panic!("the very first run blows up while starting");
        }
        std::future::ready(Ok(()))
    }

    let scheduler = Scheduler::new();
    scheduler.every("flaky", Duration::from_secs(1), job);
    tokio::time::sleep(Duration::from_millis(3500)).await;
    scheduler.shutdown().await;
    assert_eq!(RUNS.load(Ordering::SeqCst), 3);
}
