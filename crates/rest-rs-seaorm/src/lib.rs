//! SeaORM for Rest.rs: a connection pool to inject, and `#[transactional]`.
//!
//! ```toml
//! rest-rs = "0.1"
//! rest-rs-seaorm = "0.1"
//! sea-orm = { version = "2", features = ["runtime-tokio", "sqlx-postgres"] }
//! ```
//!
//! ```ignore
//! #[injectable]
//! pub struct Accounts {
//!     db: Arc<Db>,
//! }
//!
//! impl Accounts {
//!     async fn find(&self, id: i64) -> Result<account::Model> {
//!         account::Entity::find_by_id(id)
//!             .one(&*self.db)
//!             .await?
//!             .ok_or_else(|| Error::not_found("no such account"))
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
//! [`Db`] is a SeaORM connection: pass `&*self.db` wherever SeaORM wants
//! one. Inside a transaction the query runs in it; outside, on a connection
//! from the pool.

#![forbid(unsafe_code)]

mod transaction;

use std::future::Future;

use async_trait::async_trait;
use sea_orm::{
    AccessMode, ConnectOptions, ConnectionTrait, Database, DatabaseConnection, DbBackend, DbErr,
    ExecResult, IsolationLevel, QueryResult, Statement, TransactionError, TransactionOptions,
    TransactionTrait,
};

use rest_rs_di::{Container, Has, Injectable};
use rest_rs_error::Result;
use rest_rs_tx::Transactions;

pub use rest_rs_tx::DbSettings;
pub use transaction::Transaction;

use transaction::{run_callback, Callback, SeaOrm};

/// A SeaORM connection pool that knows about the current transaction.
#[derive(Clone)]
pub struct Db {
    transactions: Transactions<SeaOrm>,
}

impl Db {
    /// Wrap an existing connection, for settings [`Db::connect`] does not
    /// cover.
    pub fn new(connection: DatabaseConnection) -> Self {
        Self {
            transactions: Transactions::new(SeaOrm(connection)),
        }
    }

    /// Open a pool for `url`. Fails if the database cannot be reached.
    ///
    /// Statements are logged at `debug`, not at SeaORM's default of `info`.
    pub async fn connect(url: &str, max_connections: u32) -> std::result::Result<Self, DbErr> {
        let mut options = ConnectOptions::new(url);
        options
            .max_connections(max_connections)
            .sqlx_logging_level(log::LevelFilter::Debug);
        Ok(Self::new(Database::connect(options).await?))
    }

    /// The underlying connection pool. Queries run on it directly never
    /// take part in a transaction: prefer passing the `Db` itself.
    pub fn pool(&self) -> &DatabaseConnection {
        &self.transactions.connector().0
    }

    /// Run `work` in a transaction: commit if it returns `Ok`, roll back
    /// if it returns `Err` or panics.
    ///
    /// Called inside another transaction on the same `Db`, it joins that
    /// one: the outermost call decides the commit.
    ///
    /// Work moved to another task with `tokio::spawn` is outside the
    /// transaction. When an inner call joins this transaction and fails,
    /// the whole transaction still commits if the outer code swallows that
    /// error: pass the `Err` on to roll back.
    pub async fn transaction<T, E, F>(&self, work: F) -> std::result::Result<T, E>
    where
        F: Future<Output = std::result::Result<T, E>>,
        E: From<DbErr>,
    {
        self.transactions.run(work).await
    }

    /// Whether the database answers. For health checks.
    pub async fn ping(&self) -> std::result::Result<(), DbErr> {
        self.pool().ping().await
    }

    /// Close the pool, waiting for connections in use. Call it from
    /// `Lifecycle::on_shutdown`.
    pub async fn close(&self) {
        if let Err(error) = self.pool().close_by_ref().await {
            tracing::error!(%error, "closing the database pool failed");
        }
    }
}

#[async_trait]
impl ConnectionTrait for Db {
    fn get_database_backend(&self) -> DbBackend {
        self.pool().get_database_backend()
    }

    async fn execute_raw(&self, statement: Statement) -> std::result::Result<ExecResult, DbErr> {
        match self.transactions.current().await {
            Some(open) => open.connection.execute_raw(statement).await,
            None => self.pool().execute_raw(statement).await,
        }
    }

    async fn execute_unprepared(&self, sql: &str) -> std::result::Result<ExecResult, DbErr> {
        match self.transactions.current().await {
            Some(open) => open.connection.execute_unprepared(sql).await,
            None => self.pool().execute_unprepared(sql).await,
        }
    }

    async fn query_one_raw(
        &self,
        statement: Statement,
    ) -> std::result::Result<Option<QueryResult>, DbErr> {
        match self.transactions.current().await {
            Some(open) => open.connection.query_one_raw(statement).await,
            None => self.pool().query_one_raw(statement).await,
        }
    }

    async fn query_all_raw(
        &self,
        statement: Statement,
    ) -> std::result::Result<Vec<QueryResult>, DbErr> {
        match self.transactions.current().await {
            Some(open) => open.connection.query_all_raw(statement).await,
            None => self.pool().query_all_raw(statement).await,
        }
    }

    fn support_returning(&self) -> bool {
        self.pool().support_returning()
    }

    fn is_mock_connection(&self) -> bool {
        self.pool().is_mock_connection()
    }
}

/// What SeaORM itself uses, for example to save a model with its relations.
/// Inside a transaction these open a savepoint in it. In your own code
/// prefer `#[transactional]`.
#[async_trait]
impl TransactionTrait for Db {
    type Transaction = Transaction;

    async fn begin(&self) -> std::result::Result<Transaction, DbErr> {
        self.begin_with_options(TransactionOptions::default()).await
    }

    async fn begin_with_config(
        &self,
        isolation_level: Option<IsolationLevel>,
        access_mode: Option<AccessMode>,
    ) -> std::result::Result<Transaction, DbErr> {
        self.begin_with_options(TransactionOptions {
            isolation_level,
            access_mode,
            sqlite_transaction_mode: None,
        })
        .await
    }

    async fn begin_with_options(
        &self,
        options: TransactionOptions,
    ) -> std::result::Result<Transaction, DbErr> {
        match self.transactions.current().await {
            Some(open) => open.savepoint(options).await,
            None => Ok(Transaction::top_level(
                self.pool().begin_with_options(options).await?,
            )),
        }
    }

    async fn transaction<F, T, E>(&self, callback: F) -> std::result::Result<T, TransactionError<E>>
    where
        F: for<'c> FnOnce(&'c Transaction) -> Callback<'c, T, E> + Send,
        T: Send,
        E: std::fmt::Display + std::fmt::Debug + Send,
    {
        run_callback(self.begin().await?, callback).await
    }

    async fn transaction_with_config<F, T, E>(
        &self,
        callback: F,
        isolation_level: Option<IsolationLevel>,
        access_mode: Option<AccessMode>,
    ) -> std::result::Result<T, TransactionError<E>>
    where
        F: for<'c> FnOnce(&'c Transaction) -> Callback<'c, T, E> + Send,
        T: Send,
        E: std::fmt::Display + std::fmt::Debug + Send,
    {
        let transaction = self.begin_with_config(isolation_level, access_mode).await?;
        run_callback(transaction, callback).await
    }
}

impl<M: Has<dyn DbSettings>> Injectable<M> for Db {
    async fn build(container: &mut Container) -> Result<Self> {
        let settings = M::resolve(container).await?;
        Ok(Self::connect(&settings.url(), settings.max_connections()).await?)
    }
}
