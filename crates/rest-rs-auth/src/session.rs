use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::engine::general_purpose::URL_SAFE_NO_PAD as BASE64;
use base64::Engine;
use serde::de::DeserializeOwned;
use serde::Serialize;
use tokio::time::Instant;

use async_trait::async_trait;
use rest_rs_di::{Container, Has, Injectable};
use rest_rs_error::{Error, Result};
use rest_rs_http_types::{Cookie, Request};

/// Where session data lives. Implement it for Redis or a database to share
/// sessions between instances; [`MemorySessionStore`] keeps them in-process.
#[async_trait]
pub trait SessionStore: Send + Sync + 'static {
    /// Save `data` under `id` for `ttl`, replacing what was there.
    async fn save(&self, id: &str, data: String, ttl: Duration) -> Result<()>;
    /// The data saved under `id`, unless it expired or never existed.
    async fn load(&self, id: &str) -> Result<Option<String>>;
    async fn delete(&self, id: &str) -> Result<()>;

    /// Replace the data under `id` only if a session is still there, and
    /// say whether it was. This is what keeps a session that was just
    /// ended (a logout in another request) from coming back.
    ///
    /// The default is `load` then `save`, which leaves a small window;
    /// stores that can do it in one step should override it.
    async fn replace(&self, id: &str, data: String, ttl: Duration) -> Result<bool> {
        if self.load(id).await?.is_none() {
            return Ok(false);
        }
        self.save(id, data, ttl).await?;
        Ok(true)
    }
}

/// `now + ttl`, or the far future when that is beyond what the clock can hold.
fn expiry(now: Instant, ttl: Duration) -> Instant {
    const FAR: Duration = Duration::from_secs(100 * 365 * 24 * 60 * 60);
    now.checked_add(ttl)
        .or_else(|| now.checked_add(FAR))
        .unwrap_or(now)
}

/// Sessions kept in this process's memory.
///
/// They are lost on restart and not shared between instances: fine for
/// development and single-instance deployments.
#[derive(Default)]
pub struct MemorySessionStore {
    sessions: Mutex<HashMap<String, (String, Instant)>>,
    last_sweep: Mutex<Option<Instant>>,
}

/// Expired sessions are swept at most this often.
const SWEEP_INTERVAL: Duration = Duration::from_secs(60);

/// Past this many sessions, expired ones are swept on the next save.
const SWEEP_THRESHOLD: usize = 10_000;

impl MemorySessionStore {
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, (String, Instant)>> {
        self.sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

#[async_trait]
impl SessionStore for MemorySessionStore {
    async fn save(&self, id: &str, data: String, ttl: Duration) -> Result<()> {
        let now = Instant::now();
        let mut sessions = self.lock();
        if sessions.len() >= SWEEP_THRESHOLD {
            // Not on every save: with many live sessions each sweep is a
            // full scan that removes nothing.
            let mut last = self
                .last_sweep
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if last.is_none_or(|at| now.duration_since(at) >= SWEEP_INTERVAL) {
                sessions.retain(|_, (_, expires)| *expires > now);
                *last = Some(now);
            }
        }
        sessions.insert(id.to_owned(), (data, expiry(now, ttl)));
        Ok(())
    }

    async fn replace(&self, id: &str, data: String, ttl: Duration) -> Result<bool> {
        let now = Instant::now();
        let mut sessions = self.lock();
        match sessions.get_mut(id) {
            Some(entry) if entry.1 > now => {
                *entry = (data, expiry(now, ttl));
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    async fn load(&self, id: &str) -> Result<Option<String>> {
        let mut sessions = self.lock();
        match sessions.get(id) {
            Some((data, expires)) if *expires > Instant::now() => Ok(Some(data.clone())),
            Some(_) => {
                sessions.remove(id);
                Ok(None)
            }
            None => Ok(None),
        }
    }

    async fn delete(&self, id: &str) -> Result<()> {
        self.lock().remove(id);
        Ok(())
    }
}

impl<M: 'static> Injectable<M> for MemorySessionStore {
    async fn build(_container: &mut Container) -> Result<Self> {
        Ok(Self::new())
    }
}

/// Server-side sessions: the browser holds only a random id in a cookie,
/// the data stays in the [`SessionStore`].
///
/// ```
/// use std::sync::Arc;
/// use rest_rs::auth::{MemorySessionStore, SessionStore, Sessions};
/// use rest_rs::prelude::*;
///
/// #[derive(serde::Serialize, serde::Deserialize)]
/// pub struct Login {
///     user_id: u64,
/// }
///
/// #[injectable]
/// pub struct AuthController {
///     sessions: Arc<Sessions>,
/// }
///
/// #[controller("/auth")]
/// impl AuthController {
///     #[post("/login")]
///     async fn login(&self) -> Result<Response> {
///         // ...check the password first...
///         let cookie = self.sessions.start(&Login { user_id: 7 }).await?;
///         Ok(Response::no_content().with_cookie(cookie))
///     }
///
///     #[get("/me")]
///     async fn me(&self, req: Request) -> Result<String> {
///         let login = self.sessions.load::<Login>(&req).await?;
///         let login = login.ok_or_else(|| Error::unauthorized("sign in first"))?;
///         Ok(login.user_id.to_string())
///     }
///
///     #[post("/logout")]
///     async fn logout(&self, req: Request) -> Result<Response> {
///         Ok(Response::no_content().with_cookie(self.sessions.end(&req).await?))
///     }
/// }
///
/// #[module(
///     providers(Sessions),
///     binds(dyn SessionStore => MemorySessionStore),
///     controllers(AuthController)
/// )]
/// pub struct AuthModule;
/// ```
pub struct Sessions {
    store: Arc<dyn SessionStore>,
    cookie_name: &'static str,
    ttl: Duration,
    max_lifetime: Duration,
    secure: bool,
}

/// What is stored for a session: when it started, and the application's data.
#[derive(serde::Serialize, serde::Deserialize)]
struct Stored<T> {
    started: u64,
    data: T,
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

impl Sessions {
    /// Sessions in `store`, with a cookie named `session` that lasts 24 hours.
    pub fn new(store: Arc<dyn SessionStore>) -> Self {
        Self {
            store,
            cookie_name: "session",
            ttl: Duration::from_secs(24 * 60 * 60),
            max_lifetime: Duration::from_secs(30 * 24 * 60 * 60),
            secure: true,
        }
    }

    /// The name of the session cookie (default `session`).
    ///
    /// # Panics
    /// If `name` is not a valid cookie name (letters, digits, `-`, `_`,
    /// `.`) — here, at startup, rather than on the first login.
    pub fn cookie_name(mut self, name: &'static str) -> Self {
        let _ = Cookie::new(name, "");
        self.cookie_name = name;
        self
    }

    /// How long a session lasts after it starts, or after the last
    /// [`Sessions::update`] (default 24 hours).
    pub fn ttl(mut self, ttl: Duration) -> Self {
        self.ttl = ttl;
        self
    }

    /// The longest a session can live however often it is updated
    /// (default 30 days). After that the user logs in again, so a stolen
    /// session id cannot be kept alive forever.
    pub fn max_lifetime(mut self, max_lifetime: Duration) -> Self {
        self.max_lifetime = max_lifetime;
        self
    }

    /// `false` lets the cookie travel over plain HTTP. Only for local development.
    pub fn secure(mut self, secure: bool) -> Self {
        self.secure = secure;
        self
    }

    /// Start a new session holding `data` and return the cookie to set.
    ///
    /// Call this at login even if the browser already has a session: a
    /// fresh id is what stops session fixation.
    pub async fn start<T: Serialize>(&self, data: &T) -> Result<Cookie> {
        let mut bytes = [0u8; 32];
        getrandom::fill(&mut bytes)
            .map_err(|e| Error::internal(format!("no random source: {e}")))?;
        let id = BASE64.encode(bytes);
        let stored = Stored {
            started: now(),
            data,
        };
        let ttl = self.ttl.min(self.max_lifetime);
        self.store
            .save(&id, serde_json::to_string(&stored)?, ttl)
            .await?;
        Ok(Cookie::new(self.cookie_name, id)
            .max_age(ttl)
            .secure(self.secure))
    }

    /// The data of the request's session, or `None` without a valid one.
    pub async fn load<T: DeserializeOwned>(&self, req: &Request) -> Result<Option<T>> {
        let Some(id) = req.cookie(self.cookie_name) else {
            return Ok(None);
        };
        let Some(raw) = self.store.load(&id).await? else {
            return Ok(None);
        };
        // Data that no longer fits `T` (saved by an older version of the
        // application) is no session: the user logs in again.
        let Ok(stored) = serde_json::from_str::<Stored<T>>(&raw) else {
            return Ok(None);
        };
        if self.remaining(stored.started).is_none() {
            self.store.delete(&id).await?;
            return Ok(None);
        }
        Ok(Some(stored.data))
    }

    /// How much of the maximum lifetime a session started at `started` has left.
    fn remaining(&self, started: u64) -> Option<Duration> {
        let age = Duration::from_secs(now().saturating_sub(started));
        self.max_lifetime
            .checked_sub(age)
            .filter(|left| !left.is_zero())
    }

    /// Replace the data of the request's session, keeping its id and
    /// giving it a fresh `ttl` (never past its maximum lifetime). Returns
    /// `false` if there is no valid session to update.
    ///
    /// The browser's cookie keeps its original expiry: set the cookie from
    /// [`Sessions::start`] again if the session should outlive it.
    pub async fn update<T: Serialize>(&self, req: &Request, data: &T) -> Result<bool> {
        let Some(id) = req.cookie(self.cookie_name) else {
            return Ok(false);
        };
        let Some(raw) = self.store.load(&id).await? else {
            return Ok(false);
        };
        let started = serde_json::from_str::<Stored<serde_json::Value>>(&raw)
            .ok()
            .map(|stored| stored.started);
        let Some(left) = started.and_then(|started| self.remaining(started)) else {
            self.store.delete(&id).await?;
            return Ok(false);
        };
        let stored = Stored {
            started: started.unwrap_or_default(),
            data,
        };
        self.store
            .replace(&id, serde_json::to_string(&stored)?, self.ttl.min(left))
            .await
    }

    /// End the request's session and return the cookie that removes it.
    pub async fn end(&self, req: &Request) -> Result<Cookie> {
        if let Some(id) = req.cookie(self.cookie_name) {
            self.store.delete(&id).await?;
        }
        Ok(Cookie::removal(self.cookie_name).secure(self.secure))
    }
}

impl<M: Has<dyn SessionStore>> Injectable<M> for Sessions {
    async fn build(container: &mut Container) -> Result<Self> {
        Ok(Self::new(M::resolve(container).await?))
    }
}
