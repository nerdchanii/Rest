//! Diesel for Rest.rs, through [diesel-async]: a connection pool to inject,
//! and `#[transactional]`.
//!
//! ```toml
//! rest-rs = "0.1"
//! rest-rs-diesel = "0.1"
//! diesel = { version = "2.4", default-features = false }
//! diesel-async = { version = "0.10", features = ["postgres"] }
//! ```
//!
//! ```ignore
//! #[injectable]
//! pub struct Accounts {
//!     db: Arc<Db<AsyncPgConnection>>,
//! }
//!
//! impl Accounts {
//!     async fn add(&self, id: i64, amount: i64) -> Result<()> {
//!         diesel::update(accounts::table.find(id))
//!             .set(accounts::balance.eq(accounts::balance + amount))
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
//! the transaction's connection; outside, one from the pool.
//!
//! [diesel-async]: https://docs.rs/diesel-async

#![forbid(unsafe_code)]

mod error;
mod transaction;

use std::future::Future;
use std::ops::{Deref, DerefMut};
use std::time::Duration;

use deadpool::managed::{Manager, Object, Pool};
use deadpool::Runtime;
use diesel_async::pooled_connection::{AsyncDieselConnectionManager, PoolError};
use diesel_async::AsyncConnection;

use rest_rs_di::{Container, Has, Injectable};
use rest_rs_error::Result;
use rest_rs_tx::{Current, Transactions};

pub use error::DbError;
pub use rest_rs_tx::DbSettings;

use transaction::{Diesel, Open};

/// How long to wait for a free, new or checked connection.
const POOL_TIMEOUT: Duration = Duration::from_secs(30);

/// A diesel-async connection that can be pooled: `AsyncPgConnection`,
/// `AsyncMysqlConnection`, or `SyncConnectionWrapper<SqliteConnection>`.
/// Implemented for all of them; there is nothing to implement yourself.
pub trait Connection: AsyncConnection + 'static {
    #[doc(hidden)]
    type Manager: Manager<Type = Self, Error = PoolError>;

    #[doc(hidden)]
    fn manager(url: &str) -> Self::Manager;
}

impl<C> Connection for C
where
    C: AsyncConnection + 'static,
    AsyncDieselConnectionManager<C>: Manager<Type = C, Error = PoolError>,
{
    type Manager = AsyncDieselConnectionManager<C>;

    fn manager(url: &str) -> Self::Manager {
        AsyncDieselConnectionManager::new(url)
    }
}

/// A Diesel connection pool that knows about the current transaction.
pub struct Db<C: Connection> {
    transactions: Transactions<Diesel<C>>,
}

impl<C: Connection> Clone for Db<C> {
    fn clone(&self) -> Self {
        Self {
            transactions: self.transactions.clone(),
        }
    }
}

impl<C: Connection> Db<C> {
    /// Wrap an existing `diesel_async::pooled_connection::deadpool::Pool`,
    /// for settings [`Db::connect`] does not cover, such as TLS.
    pub fn new(pool: Pool<C::Manager>) -> Self {
        Self {
            transactions: Transactions::new(Diesel(pool)),
        }
    }

    /// Open a pool for `url`. Fails if the database cannot be reached.
    pub async fn connect(url: &str, max_connections: u32) -> std::result::Result<Self, DbError> {
        let pool = Pool::builder(C::manager(url))
            .max_size(max_connections as usize)
            .runtime(Runtime::Tokio1)
            .wait_timeout(Some(POOL_TIMEOUT))
            .create_timeout(Some(POOL_TIMEOUT))
            .recycle_timeout(Some(POOL_TIMEOUT))
            .build()
            .expect("the runtime the timeouts need is set");
        let db = Self::new(pool);
        db.ping().await?;
        Ok(db)
    }

    /// The underlying pool. Queries run on it directly never take part in
    /// a transaction: prefer [`Db::conn`].
    pub fn pool(&self) -> &Pool<C::Manager> {
        &self.transactions.connector().0
    }

    /// The connection to run a query on: the current transaction's inside
    /// [`Db::transaction`], otherwise one from the pool.
    ///
    /// Use it for one query and let it go: `&mut *db.conn().await?`.
    /// Holding one while asking for another inside a transaction waits forever.
    pub async fn conn(&self) -> std::result::Result<Conn<C>, DbError> {
        match self.transactions.current().await {
            Some(transaction) => Ok(Conn(Kind::Transaction(transaction))),
            None => Ok(Conn(Kind::Pooled(self.pool().get().await?))),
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
        E: From<DbError>,
    {
        self.transactions.run(work).await
    }

    /// Whether the database answers. For health checks.
    pub async fn ping(&self) -> std::result::Result<(), DbError> {
        // The pool connects, or checks the connection it already has.
        drop(self.pool().get().await?);
        Ok(())
    }

    /// Close the pool. Connections in use are closed when they are given
    /// back. Call it from `Lifecycle::on_shutdown`.
    pub async fn close(&self) {
        self.pool().close();
    }
}

/// A connection from [`Db::conn`]. Dereferences to the diesel-async
/// connection, so `&mut *conn` is what queries take.
pub struct Conn<C: Connection>(Kind<C>);

enum Kind<C: Connection> {
    Pooled(Object<C::Manager>),
    Transaction(Current<Open<C>>),
}

impl<C: Connection> Deref for Conn<C> {
    type Target = C;

    fn deref(&self) -> &C {
        match &self.0 {
            Kind::Pooled(connection) => connection,
            Kind::Transaction(open) => open.connection(),
        }
    }
}

impl<C: Connection> DerefMut for Conn<C> {
    fn deref_mut(&mut self) -> &mut C {
        match &mut self.0 {
            Kind::Pooled(connection) => connection,
            Kind::Transaction(open) => open.connection_mut(),
        }
    }
}

impl<M, C> Injectable<M> for Db<C>
where
    M: Has<dyn DbSettings>,
    C: Connection,
{
    async fn build(container: &mut Container) -> Result<Self> {
        let settings = M::resolve(container).await?;
        Ok(Self::connect(&settings.url(), settings.max_connections()).await?)
    }
}
