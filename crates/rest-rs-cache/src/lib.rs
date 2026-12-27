//! A cache for values that are slow to produce: the result of a query, a
//! call to another service, a rendered page.
//!
//! ```ignore
//! #[injectable]
//! pub struct ProductService {
//!     cache: Arc<Cache>,
//!     products: Arc<dyn ProductRepository>,
//! }
//!
//! impl ProductService {
//!     pub async fn find(&self, id: u64) -> Result<Product> {
//!         self.cache
//!             .get_or_load(&format!("product:{id}"), Duration::from_secs(60), || {
//!                 self.products.find(id)
//!             })
//!             .await
//!     }
//!
//!     pub async fn rename(&self, id: u64, name: String) -> Result<()> {
//!         self.products.rename(id, name).await?;
//!         self.cache.delete(&format!("product:{id}")).await
//!     }
//! }
//! ```
//!
//! [`Cache`] is the provider services use. Where the values are kept is a
//! [`CacheStore`]: [`MemoryCache`] (this process only) or, from the
//! `rest-rs-redis` crate, `RedisCache` (shared by every instance).
//!
//! ```ignore
//! #[module(
//!     providers(Cache),
//!     binds(dyn CacheStore => MemoryCache),
//!     exports(Cache),
//! )]
//! pub struct CacheModule;
//! ```

#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::de::DeserializeOwned;
use serde::Serialize;
use tokio::time::Instant;

use async_trait::async_trait;
use rest_rs_di::{Container, Has, Injectable};
use rest_rs_error::{Error, Result};

/// Where cached values are kept. Values are opaque text (JSON written by
/// [`Cache`]); a store only has to keep them until they expire.
#[async_trait]
pub trait CacheStore: Send + Sync + 'static {
    async fn get(&self, key: &str) -> Result<Option<String>>;
    async fn set(&self, key: &str, value: String, ttl: Duration) -> Result<()>;
    async fn delete(&self, key: &str) -> Result<()>;
}

/// A typed cache on top of a [`CacheStore`].
pub struct Cache {
    store: Arc<dyn CacheStore>,
    /// One loader at a time for each key: see [`Cache::get_or_load`].
    loading: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
}

impl Cache {
    pub fn new(store: Arc<dyn CacheStore>) -> Self {
        Self {
            store,
            loading: Mutex::new(HashMap::new()),
        }
    }

    /// The cached value, or `None` when there is none, it has expired, or
    /// it no longer has the shape of `T` (after a deploy that changed the
    /// type, say): a cache may always answer "I don't have it".
    pub async fn get<T: DeserializeOwned>(&self, key: &str) -> Result<Option<T>> {
        Ok(self
            .store
            .get(key)
            .await?
            .and_then(|text| serde_json::from_str(&text).ok()))
    }

    pub async fn set<T: Serialize + ?Sized>(
        &self,
        key: &str,
        value: &T,
        ttl: Duration,
    ) -> Result<()> {
        let text = serde_json::to_string(value)
            .map_err(|e| Error::internal(format!("the cached value cannot be serialized: {e}")))?;
        self.store.set(key, text, ttl).await
    }

    /// Forget a value, e.g. after the data it was made from changed.
    pub async fn delete(&self, key: &str) -> Result<()> {
        self.store.delete(key).await
    }

    /// The cached value, or the result of `load`, which is then cached for
    /// `ttl`. An `Err` from `load` is returned and not cached.
    ///
    /// When many requests miss the same key at once, one of them loads and
    /// the others wait for its result, so a popular value that expires does
    /// not send every request to the database together. (Per process: with
    /// a shared store, each instance may load once.)
    ///
    /// A store that fails (Redis is down) does not fail the request: the
    /// value is loaded as if it were not cached, and the failure is logged.
    pub async fn get_or_load<T, F, Fut>(&self, key: &str, ttl: Duration, load: F) -> Result<T>
    where
        T: Serialize + DeserializeOwned,
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<T>>,
    {
        if let Some(value) = self.lookup(key).await {
            return Ok(value);
        }
        let turn = self
            .loading
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .entry(key.to_owned())
            .or_default()
            .clone();
        let result = {
            let _loading = turn.lock().await;
            // Someone else may have loaded it while this request waited.
            match self.lookup(key).await {
                Some(value) => Ok(value),
                None => match load().await {
                    Ok(value) => {
                        if let Err(error) = self.set(key, &value, ttl).await {
                            tracing::warn!(key, ?error, "could not write to the cache");
                        }
                        Ok(value)
                    }
                    Err(error) => Err(error),
                },
            }
        };
        // Forget the turn once nobody else is waiting for it.
        let mut loading = self
            .loading
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if Arc::strong_count(&turn) <= 2 {
            loading.remove(key);
        }
        result
    }

    async fn lookup<T: DeserializeOwned>(&self, key: &str) -> Option<T> {
        match self.get(key).await {
            Ok(value) => value,
            Err(error) => {
                tracing::warn!(key, ?error, "could not read from the cache");
                None
            }
        }
    }
}

impl<M: Has<dyn CacheStore>> Injectable<M> for Cache {
    async fn build(container: &mut Container) -> Result<Self> {
        Ok(Self::new(M::resolve(container).await?))
    }
}

/// Values kept in this process's memory. They are lost on restart and not
/// shared between instances: with several instances, each has its own
/// copy, which may differ until it expires.
pub struct MemoryCache {
    entries: Mutex<HashMap<String, (String, Instant)>>,
    max_entries: usize,
}

impl Default for MemoryCache {
    fn default() -> Self {
        Self::new()
    }
}

impl MemoryCache {
    /// Holds at most 10,000 values.
    pub fn new() -> Self {
        Self::with_max_entries(10_000)
    }

    /// When full, expired values are dropped first, then the ones that
    /// expire soonest.
    pub fn with_max_entries(max_entries: usize) -> Self {
        Self {
            entries: Mutex::new(HashMap::new()),
            max_entries: max_entries.max(1),
        }
    }

    fn entries(&self) -> std::sync::MutexGuard<'_, HashMap<String, (String, Instant)>> {
        self.entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

impl<M> Injectable<M> for MemoryCache {
    async fn build(_: &mut Container) -> Result<Self> {
        Ok(Self::new())
    }
}

#[async_trait]
impl CacheStore for MemoryCache {
    async fn get(&self, key: &str) -> Result<Option<String>> {
        let mut entries = self.entries();
        match entries.get(key) {
            Some((value, expires)) if *expires > Instant::now() => Ok(Some(value.clone())),
            Some(_) => {
                entries.remove(key);
                Ok(None)
            }
            None => Ok(None),
        }
    }

    async fn set(&self, key: &str, value: String, ttl: Duration) -> Result<()> {
        let now = Instant::now();
        // A time too far away to represent means "as late as can be".
        let expires = now
            .checked_add(ttl)
            .unwrap_or_else(|| now + Duration::from_secs(60 * 60 * 24 * 365 * 30));
        let mut entries = self.entries();
        if entries.len() >= self.max_entries && !entries.contains_key(key) {
            entries.retain(|_, (_, expires)| *expires > now);
            // Still full: make room for a tenth, soonest to expire first.
            if entries.len() >= self.max_entries {
                let mut by_expiry: Vec<(Instant, String)> = entries
                    .iter()
                    .map(|(key, (_, expires))| (*expires, key.clone()))
                    .collect();
                by_expiry.sort_unstable();
                for (_, key) in by_expiry.into_iter().take(self.max_entries / 10 + 1) {
                    entries.remove(&key);
                }
            }
        }
        entries.insert(key.to_owned(), (value, expires));
        Ok(())
    }

    async fn delete(&self, key: &str) -> Result<()> {
        self.entries().remove(key);
        Ok(())
    }
}
