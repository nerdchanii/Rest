use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use rest_rs_auth::SessionStore;
use rest_rs_di::{Container, Has, Injectable};
use rest_rs_error::Result;

use crate::{failed, Redis};

/// Sessions kept in Redis, so every instance sees the same ones and they
/// survive a restart. Redis removes them when they expire.
///
/// Bind it as the session store: `binds(dyn SessionStore => RedisSessionStore)`.
pub struct RedisSessionStore {
    redis: Redis,
    prefix: String,
}

impl RedisSessionStore {
    pub fn new(redis: Redis) -> Self {
        Self {
            redis,
            prefix: "session:".to_owned(),
        }
    }

    /// The key prefix (default `session:`). Give each application its own
    /// when several share one Redis.
    pub fn prefix(mut self, prefix: impl Into<String>) -> Self {
        self.prefix = prefix.into();
        self
    }

    fn key(&self, id: &str) -> String {
        format!("{}{id}", self.prefix)
    }
}

#[async_trait]
impl SessionStore for RedisSessionStore {
    async fn save(&self, id: &str, data: String, ttl: Duration) -> Result<()> {
        redis::cmd("SET")
            .arg(self.key(id))
            .arg(data)
            .arg("PX")
            .arg(crate::millis(ttl))
            .query_async::<()>(&mut self.redis.connection())
            .await
            .map_err(|e| failed("saving the session failed", &e))
    }

    /// One step (`SET .. XX`): a session ended meanwhile stays ended.
    async fn replace(&self, id: &str, data: String, ttl: Duration) -> Result<bool> {
        redis::cmd("SET")
            .arg(self.key(id))
            .arg(data)
            .arg("PX")
            .arg(crate::millis(ttl))
            .arg("XX")
            .query_async::<Option<String>>(&mut self.redis.connection())
            .await
            .map(|reply| reply.is_some())
            .map_err(|e| failed("updating the session failed", &e))
    }

    async fn load(&self, id: &str) -> Result<Option<String>> {
        redis::cmd("GET")
            .arg(self.key(id))
            .query_async::<Option<String>>(&mut self.redis.connection())
            .await
            .map_err(|e| failed("loading the session failed", &e))
    }

    async fn delete(&self, id: &str) -> Result<()> {
        redis::cmd("DEL")
            .arg(self.key(id))
            .query_async::<()>(&mut self.redis.connection())
            .await
            .map_err(|e| failed("deleting the session failed", &e))
    }
}

impl<M: Has<Redis>> Injectable<M> for RedisSessionStore {
    async fn build(container: &mut Container) -> Result<Self> {
        let redis: Arc<Redis> = M::resolve(container).await?;
        Ok(Self::new((*redis).clone()))
    }
}
