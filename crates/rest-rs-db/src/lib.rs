//! Database access and transactions on top of [sqlx], behind the `sqlx`
//! feature. Add sqlx yourself with the driver you use:
//!
//! ```toml
//! rest-rs = { version = "0.1", features = ["sqlx"] }
//! sqlx = { version = "0.9", features = ["runtime-tokio", "postgres"] }
//! ```
//!
//! ```ignore
//! #[injectable]
//! pub struct Accounts {
//!     db: Arc<Db<Postgres>>,
//! }
//!
//! impl Accounts {
//!     async fn add(&self, id: i64, amount: i64) -> Result<()> {
//!         sqlx::query("UPDATE accounts SET balance = balance + $1 WHERE id = $2")
//!             .bind(amount)
//!             .bind(id)
//!             .execute(&mut *self.db.conn().await?)
//!             .await?;
//!         Ok(())
//!     }
//!
//!     /// Both updates happen, or neither does.
//!     #[transactional(self.db)]
//!     pub async fn transfer(&self, from: i64, to: i64, amount: i64) -> Result<()> {
//!         self.add(from, -amount).await?;
//!         self.add(to, amount).await
//!     }
//! }
//! ```
//!
//! Every query goes through [`Db::conn`]. Inside a transaction it hands out
//! the transaction's connection; outside, one from the pool. That is what
//! lets `add` above take part in `transfer`'s transaction without being
//! passed anything.

#![forbid(unsafe_code)]

use std::any::Any;
use std::future::Future;
use std::ops::{Deref, DerefMut};
use std::sync::Arc;

use sqlx::pool::{PoolConnection, PoolOptions};
use sqlx::{Database, Pool, Transaction};
use tokio::sync::{Mutex, OwnedMutexGuard};

use rest_rs_di::{Container, Has, Injectable};
use rest_rs_error::Result;

/// The transactions open in the current task, innermost first.
struct Scope {
    /// Which [`Db`] the transaction belongs to.
    db: usize,
    /// An `Arc<Slot<DB>>`.
    slot: Arc<dyn Any + Send + Sync>,
    outer: Option<Arc<Scope>>,
}

type Slot<DB> = Mutex<Option<Transaction<'static, DB>>>;

tokio::task_local! {
    static CURRENT: Arc<Scope>;
}

/// Where the connection settings come from. Implement it on your
/// configuration provider and bind it: `binds(dyn DbSettings => AppConfig)`.
pub trait DbSettings: Send + Sync + 'static {
    /// The connection URL, e.g. `postgres://user:pass@host/db`.
    fn url(&self) -> String;

    /// The most connections the pool opens (default 10).
    fn max_connections(&self) -> u32 {
        10
    }
}

/// A connection pool that knows about the current transaction.
pub struct Db<DB: Database> {
    pool: Pool<DB>,
    /// Identity of this `Db`, shared by its clones.
    id: Arc<()>,
}

impl<DB: Database> Clone for Db<DB> {
    fn clone(&self) -> Self {
        Self {
            pool: self.pool.clone(),
            id: self.id.clone(),
        }
    }
}

impl<DB: Database> Db<DB> {
    /// Wrap an existing pool.
    pub fn new(pool: Pool<DB>) -> Self {
        Self {
            pool,
            id: Arc::new(()),
        }
    }

    /// Open a pool for `url`. Fails if the database cannot be reached.
    pub async fn connect(
        url: &str,
        max_connections: u32,
    ) -> std::result::Result<Self, sqlx::Error> {
        Ok(Self::new(
            PoolOptions::<DB>::new()
                .max_connections(max_connections)
                .connect(url)
                .await?,
        ))
    }

    /// The underlying pool. Queries run on it directly never take part in
    /// a transaction: prefer [`Db::conn`].
    pub fn pool(&self) -> &Pool<DB> {
        &self.pool
    }

    /// The connection to run a query on: the current transaction's inside
    /// [`Db::transaction`], otherwise one from the pool.
    ///
    /// Use it for one query and let it go: `&mut *db.conn().await?`.
    /// Holding one while asking for another inside a transaction waits forever.
    pub async fn conn(&self) -> std::result::Result<Conn<DB>, sqlx::Error> {
        match self.current() {
            Some(slot) => Ok(Conn(Kind::Transaction(slot.lock_owned().await))),
            None => Ok(Conn(Kind::Pooled(self.pool.acquire().await?))),
        }
    }

    /// Run `work` in a transaction: commit if it returns `Ok`, roll back
    /// if it returns `Err` or panics.
    ///
    /// Called inside another transaction on the same `Db`, it joins that
    /// one: the outermost call decides the commit.
    ///
    /// Work moved to another task with `tokio::spawn` is outside the
    /// transaction. A connection from [`Db::conn`] must not leave `work`
    /// (in a spawned task, or stored somewhere): if one is still held when
    /// `work` finishes, nothing is committed and this returns an error.
    ///
    /// When an inner call joins this transaction and fails, the whole
    /// transaction still commits if the outer code swallows that error:
    /// pass the `Err` on to roll back.
    pub async fn transaction<T, E, F>(&self, work: F) -> std::result::Result<T, E>
    where
        F: Future<Output = std::result::Result<T, E>>,
        E: From<sqlx::Error>,
    {
        if self.current().is_some() {
            return work.await;
        }

        let slot: Arc<Slot<DB>> = Arc::new(Mutex::new(Some(self.pool.begin().await?)));
        let scope = Arc::new(Scope {
            db: self.key(),
            slot: slot.clone(),
            outer: CURRENT.try_with(Arc::clone).ok(),
        });
        let outcome = CURRENT.scope(scope, work).await;

        // Every connection handed out inside `work` is back by now, unless
        // one was moved somewhere that outlives it. Waiting for that one
        // could wait forever, so the transaction is given up instead: it
        // rolls back when the stray connection is dropped.
        let transaction = match slot.try_lock() {
            Ok(mut slot) => slot.take(),
            Err(_) => {
                tracing::error!(
                    "a connection from `Db::conn` outlived its transaction (moved to another task or stored?); rolling back"
                );
                return match outcome {
                    Err(error) => Err(error),
                    Ok(_) => Err(E::from(sqlx::Error::Protocol(
                        "a connection outlived its transaction; nothing was committed".to_owned(),
                    ))),
                };
            }
        };
        match (transaction, outcome) {
            (Some(transaction), Ok(value)) => {
                transaction.commit().await?;
                Ok(value)
            }
            (Some(transaction), Err(error)) => {
                if let Err(rollback) = transaction.rollback().await {
                    tracing::error!(error = %rollback, "rollback failed");
                }
                Err(error)
            }
            (None, outcome) => outcome,
        }
    }

    /// Whether the database answers. For health checks.
    pub async fn ping(&self) -> std::result::Result<(), sqlx::Error> {
        use sqlx::Connection;
        self.pool.acquire().await?.ping().await
    }

    /// Close the pool, waiting for connections in use. Call it from
    /// `Lifecycle::on_shutdown`.
    pub async fn close(&self) {
        self.pool.close().await;
    }

    fn key(&self) -> usize {
        Arc::as_ptr(&self.id) as usize
    }

    /// The slot of the innermost open transaction on this `Db`.
    fn current(&self) -> Option<Arc<Slot<DB>>> {
        let mut scope = CURRENT.try_with(Arc::clone).ok();
        while let Some(current) = scope {
            if current.db == self.key() {
                return current.slot.clone().downcast::<Slot<DB>>().ok();
            }
            scope = current.outer.clone();
        }
        None
    }
}

/// A connection from [`Db::conn`]. Dereferences to the driver's connection,
/// so `&mut *conn` is an sqlx executor.
pub struct Conn<DB: Database>(Kind<DB>);

enum Kind<DB: Database> {
    Pooled(PoolConnection<DB>),
    Transaction(OwnedMutexGuard<Option<Transaction<'static, DB>>>),
}

impl<DB: Database> Deref for Conn<DB> {
    type Target = DB::Connection;

    fn deref(&self) -> &Self::Target {
        match &self.0 {
            Kind::Pooled(connection) => connection,
            Kind::Transaction(guard) => guard
                .as_ref()
                .expect("the transaction is open while its scope runs"),
        }
    }
}

impl<DB: Database> DerefMut for Conn<DB> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        match &mut self.0 {
            Kind::Pooled(connection) => connection,
            Kind::Transaction(guard) => guard
                .as_mut()
                .expect("the transaction is open while its scope runs"),
        }
    }
}

impl<M, DB> Injectable<M> for Db<DB>
where
    M: Has<dyn DbSettings>,
    DB: Database,
{
    async fn build(container: &mut Container) -> Result<Self> {
        let settings = M::resolve(container).await?;
        Ok(Self::connect(&settings.url(), settings.max_connections()).await?)
    }
}
