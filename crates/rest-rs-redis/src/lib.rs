//! Redis for [Rest.rs](https://github.com/nerdchanii/rest): what an
//! application needs once it runs as more than one instance.
//!
//! | Type | Solves |
//! |---|---|
//! | [`RedisSessionStore`] | sessions shared by every instance |
//! | [`rate_limit`] | one request budget per client across instances |
//! | [`RedisLock`] | a scheduled job that must run on one instance only |
//!
//! ```no_run
//! use std::sync::Arc;
//! use rest_rs::auth::{SessionStore, Sessions};
//! use rest_rs::prelude::*;
//! use rest_rs_redis::{Redis, RedisSessionStore, RedisSettings};
//!
//! #[injectable]
//! pub struct AppConfig;
//!
//! impl RedisSettings for AppConfig {
//!     fn url(&self) -> String {
//!         "redis://127.0.0.1:6379".to_owned()
//!     }
//! }
//!
//! #[module(
//!     providers(Redis, Sessions),
//!     binds(dyn RedisSettings => AppConfig, dyn SessionStore => RedisSessionStore),
//! )]
//! pub struct AuthModule;
//! ```

mod cache;
mod lock;
mod rate_limit;
mod session;

use redis::aio::ConnectionManager;
use rest_rs_di::{Container, Has, Injectable};
use rest_rs_error::{Error, Result};

pub use cache::RedisCache;
pub use lock::{Lock, RedisLock};
pub use rate_limit::rate_limit;
pub use session::RedisSessionStore;

/// Where the connection URL comes from. Implement it on your configuration
/// provider and bind it: `binds(dyn RedisSettings => AppConfig)`.
pub trait RedisSettings: Send + Sync + 'static {
    /// For example `redis://:password@host:6379/0`, or `rediss://` for TLS
    /// (which needs one of the `redis` crate's TLS features enabled in your
    /// own `Cargo.toml`).
    fn url(&self) -> String;
}

/// A connection to Redis that reconnects by itself. Cheap to clone; every
/// clone shares the same connection.
#[derive(Clone)]
pub struct Redis {
    manager: ConnectionManager,
}

impl Redis {
    /// Connect, failing if the server cannot be reached.
    pub async fn connect(url: &str) -> Result<Self> {
        // The URL may hold a password: keep it out of the error.
        let client = redis::Client::open(url).map_err(|e| failed("invalid Redis URL", &e))?;
        let manager = client
            .get_connection_manager()
            .await
            .map_err(|e| failed("connecting to Redis failed", &e))?;
        Ok(Self { manager })
    }

    /// The underlying connection, for your own commands with the `redis` crate.
    pub fn connection(&self) -> ConnectionManager {
        self.manager.clone()
    }

    /// Whether the server answers, for a health check.
    pub async fn ping(&self) -> Result<()> {
        redis::cmd("PING")
            .query_async::<String>(&mut self.connection())
            .await
            .map(|_| ())
            .map_err(|e| failed("Redis did not answer", &e))
    }
}

impl<M: Has<dyn RedisSettings>> Injectable<M> for Redis {
    async fn build(container: &mut Container) -> Result<Self> {
        let settings = M::resolve(container).await?;
        Self::connect(&settings.url()).await
    }
}

/// A `500` whose cause goes to the log, not to the client.
pub(crate) fn failed(what: &str, error: &redis::RedisError) -> Error {
    Error::internal(format!("{what}: {}", error.category()))
}

#[cfg(test)]
mod tests {
    #[test]
    fn errors_do_not_repeat_the_url() {
        let error = redis::Client::open("not-a-scheme://user:hunter2@host").unwrap_err();
        let shown = format!("{:?}", super::failed("invalid Redis URL", &error));
        assert!(!shown.contains("hunter2"), "{shown}");
    }
}

/// A duration as the milliseconds Redis accepts: at least 1, and within
/// what it can add to the current time (about 100 years at most).
pub(crate) fn millis(duration: std::time::Duration) -> u64 {
    const MOST: u64 = 100 * 365 * 24 * 60 * 60 * 1000;
    u64::try_from(duration.as_millis())
        .unwrap_or(MOST)
        .clamp(1, MOST)
}

#[cfg(test)]
mod millis_tests {
    use std::time::Duration;

    #[test]
    fn durations_are_clamped_to_what_redis_accepts() {
        assert_eq!(super::millis(Duration::ZERO), 1);
        assert_eq!(super::millis(Duration::from_secs(2)), 2000);
        assert!(super::millis(Duration::MAX) < i64::MAX as u64 / 1000);
    }
}
