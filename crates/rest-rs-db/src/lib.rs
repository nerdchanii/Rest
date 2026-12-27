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

use std::future::Future;
use std::ops::{Deref, DerefMut};

use sqlx::pool::{PoolConnection, PoolOptions};
use sqlx::{Database, Pool, Transaction};

use rest_rs_di::{Container, Has, Injectable};
use rest_rs_error::Result;
use rest_rs_tx::{Connector, Current, Transactions};

pub use rest_rs_tx::DbSettings;

/// How sqlx runs a transaction.
struct Sqlx<DB: Database>(Pool<DB>);

impl<DB: Database> Clone for Sqlx<DB> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<DB: Database> Connector for Sqlx<DB> {
    type Transaction = Transaction<'static, DB>;
    type Error = sqlx::Error;

    async fn begin(&self) -> std::result::Result<Self::Transaction, sqlx::Error> {
        self.0.begin().await
    }

    async fn commit(transaction: Self::Transaction) -> std::result::Result<(), sqlx::Error> {
        transaction.commit().await
    }

    async fn rollback(transaction: Self::Transaction) -> std::result::Result<(), sqlx::Error> {
        transaction.rollback().await
    }

    fn escaped(message: &'static str) -> sqlx::Error {
        sqlx::Error::Protocol(message.to_owned())
    }
}

/// A connection pool that knows about the current transaction.
pub struct Db<DB: Database> {
    transactions: Transactions<Sqlx<DB>>,
}

impl<DB: Database> Clone for Db<DB> {
    fn clone(&self) -> Self {
        Self {
            transactions: self.transactions.clone(),
        }
    }
}

impl<DB: Database> Db<DB> {
    /// Wrap an existing pool.
    pub fn new(pool: Pool<DB>) -> Self {
        Self {
            transactions: Transactions::new(Sqlx(pool)),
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
        &self.transactions.connector().0
    }

    /// The connection to run a query on: the current transaction's inside
    /// [`Db::transaction`], otherwise one from the pool.
    ///
    /// Use it for one query and let it go: `&mut *db.conn().await?`.
    /// Holding one while asking for another inside a transaction waits forever.
    pub async fn conn(&self) -> std::result::Result<Conn<DB>, sqlx::Error> {
        match self.transactions.current().await {
            Some(transaction) => Ok(Conn(Kind::Transaction(transaction))),
            None => Ok(Conn(Kind::Pooled(self.pool().acquire().await?))),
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
        self.transactions.run(work).await
    }

    /// Whether the database answers. For health checks.
    pub async fn ping(&self) -> std::result::Result<(), sqlx::Error> {
        use sqlx::Connection;
        self.pool().acquire().await?.ping().await
    }

    /// Close the pool, waiting for connections in use. Call it from
    /// `Lifecycle::on_shutdown`.
    pub async fn close(&self) {
        self.pool().close().await;
    }
}

/// A connection from [`Db::conn`]. Dereferences to the driver's connection,
/// so `&mut *conn` is an sqlx executor.
pub struct Conn<DB: Database>(Kind<DB>);

enum Kind<DB: Database> {
    Pooled(PoolConnection<DB>),
    Transaction(Current<Transaction<'static, DB>>),
}

impl<DB: Database> Deref for Conn<DB> {
    type Target = DB::Connection;

    fn deref(&self) -> &Self::Target {
        match &self.0 {
            Kind::Pooled(connection) => connection,
            Kind::Transaction(transaction) => transaction,
        }
    }
}

impl<DB: Database> DerefMut for Conn<DB> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        match &mut self.0 {
            Kind::Pooled(connection) => connection,
            Kind::Transaction(transaction) => transaction,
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
