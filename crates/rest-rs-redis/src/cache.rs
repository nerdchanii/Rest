use std::time::Duration;

use async_trait::async_trait;
use rest_rs_cache::CacheStore;
use rest_rs_di::{Container, Has, Injectable};
use rest_rs_error::Result;

use crate::{failed, Redis};

/// Cached values kept in Redis, so every instance shares them and a value
/// deleted on one instance is gone for all. Redis removes them when they
/// expire.
///
/// Bind it as the cache store: `binds(dyn CacheStore => RedisCache)`.
pub struct RedisCache {
    redis: Redis,
    prefix: String,
}

impl RedisCache {
    pub fn new(redis: Redis) -> Self {
        Self {
            redis,
            prefix: "cache:".to_owned(),
        }
    }

    /// The key prefix (default `cache:`). Give each application its own
    /// when several share one Redis.
    pub fn prefix(mut self, prefix: impl Into<String>) -> Self {
        self.prefix = prefix.into();
        self
    }

    fn key(&self, key: &str) -> String {
        format!("{}{key}", self.prefix)
    }
}

impl<M: Has<Redis>> Injectable<M> for RedisCache {
    async fn build(container: &mut Container) -> Result<Self> {
        let redis = M::resolve(container).await?;
        Ok(Self::new((*redis).clone()))
    }
}

#[async_trait]
impl CacheStore for RedisCache {
    async fn get(&self, key: &str) -> Result<Option<String>> {
        redis::cmd("GET")
            .arg(self.key(key))
            .query_async::<Option<String>>(&mut self.redis.connection())
            .await
            .map_err(|e| failed("reading from the cache failed", &e))
    }

    async fn set(&self, key: &str, value: String, ttl: Duration) -> Result<()> {
        redis::cmd("SET")
            .arg(self.key(key))
            .arg(value)
            .arg("PX")
            .arg(crate::millis(ttl))
            .query_async::<()>(&mut self.redis.connection())
            .await
            .map_err(|e| failed("writing to the cache failed", &e))
    }

    async fn delete(&self, key: &str) -> Result<()> {
        redis::cmd("DEL")
            .arg(self.key(key))
            .query_async::<()>(&mut self.redis.connection())
            .await
            .map_err(|e| failed("deleting from the cache failed", &e))
    }
}
