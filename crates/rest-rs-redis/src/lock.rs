use std::sync::Arc;
use std::time::Duration;

use rest_rs::{Container, Has, Injectable, Result};

use crate::{failed, Redis};

/// Deletes the lock only if it is still ours.
const RELEASE: &str = r#"
if redis.call('GET', KEYS[1]) == ARGV[1] then
  return redis.call('DEL', KEYS[1])
end
return 0
"#;

/// Locks shared by every instance, for work that must happen once: a
/// scheduled job, a migration, a cache refill.
///
/// ```no_run
/// # async fn demo(locks: &rest_rs_redis::RedisLock) -> rest_rs::Result<()> {
/// use std::time::Duration;
///
/// // In a scheduled job that every instance runs:
/// let Some(lock) = locks.try_acquire("nightly-report", Duration::from_secs(300)).await? else {
///     return Ok(()); // another instance is doing it
/// };
/// // ... the work ...
/// lock.release().await;
/// # Ok(())
/// # }
/// ```
///
/// * the lock expires after `ttl` even if the holder crashes: choose a
///   `ttl` comfortably longer than the work takes
/// * if the work outlasts `ttl`, another instance can start it too; this is
///   a single-Redis lock that avoids duplicate work, not a guarantee to
///   build correctness on
pub struct RedisLock {
    redis: Redis,
    prefix: String,
}

impl RedisLock {
    pub fn new(redis: Redis) -> Self {
        Self {
            redis,
            prefix: "lock:".to_owned(),
        }
    }

    /// The key prefix (default `lock:`).
    pub fn prefix(mut self, prefix: impl Into<String>) -> Self {
        self.prefix = prefix.into();
        self
    }

    /// Take the lock `name` for at most `ttl`. `None` means someone else
    /// holds it; this does not wait.
    pub async fn try_acquire(&self, name: &str, ttl: Duration) -> Result<Option<Lock>> {
        let mut token = [0u8; 16];
        getrandom::fill(&mut token).map_err(|e| {
            rest_rs::Error::internal(format!("no randomness for the lock token: {e}"))
        })?;
        let token: String = token.iter().map(|byte| format!("{byte:02x}")).collect();
        let key = format!("{}{name}", self.prefix);

        let taken: Option<String> = redis::cmd("SET")
            .arg(&key)
            .arg(&token)
            .arg("NX")
            .arg("PX")
            .arg(u64::try_from(ttl.as_millis()).unwrap_or(u64::MAX).max(1))
            .query_async(&mut self.redis.connection())
            .await
            .map_err(|e| failed("taking the lock failed", &e))?;
        Ok(taken.map(|_| Lock {
            redis: self.redis.clone(),
            key,
            token,
        }))
    }
}

impl<M: Has<Redis>> Injectable<M> for RedisLock {
    async fn build(container: &mut Container) -> Result<Self> {
        let redis: Arc<Redis> = M::resolve(container).await?;
        Ok(Self::new((*redis).clone()))
    }
}

/// A held lock. Release it when the work is done; otherwise it lasts until
/// its `ttl` runs out.
#[must_use = "the lock is held until `release` is called or its ttl runs out"]
pub struct Lock {
    redis: Redis,
    key: String,
    token: String,
}

impl Lock {
    /// Give the lock up. A lock that already expired, and may since have
    /// been taken by someone else, is left alone.
    pub async fn release(self) {
        let released: redis::RedisResult<i64> = redis::Script::new(RELEASE)
            .key(&self.key)
            .arg(&self.token)
            .invoke_async(&mut self.redis.connection())
            .await;
        if let Err(error) = released {
            tracing::warn!(error = %error.category(), "releasing a lock failed; it will expire by itself");
        }
    }
}
