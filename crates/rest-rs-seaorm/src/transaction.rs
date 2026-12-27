//! Transactions as SeaORM sees them.

use std::fmt::{Debug, Display};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use sea_orm::{
    AccessMode, ConnectionTrait, DatabaseConnection, DatabaseTransaction, DbBackend, DbErr,
    ExecResult, IsolationLevel, QueryResult, Statement, TransactionError, TransactionOptions,
    TransactionSession, TransactionTrait,
};

use rest_rs_tx::Connector;

/// How SeaORM runs a transaction.
#[derive(Clone)]
pub(crate) struct SeaOrm(pub(crate) DatabaseConnection);

/// The transaction of `Db::transaction`.
pub(crate) struct Open {
    pub(crate) connection: DatabaseTransaction,
    scope: ScopeGuard,
}

/// Set once the transaction around a savepoint is over. The savepoints
/// hold clones, so the count also tells whether any is still open.
struct ScopeGuard(Arc<AtomicBool>);

impl Drop for ScopeGuard {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

impl Open {
    pub(crate) async fn savepoint(
        &self,
        options: TransactionOptions,
    ) -> Result<Transaction, DbErr> {
        Ok(Transaction {
            connection: self.connection.begin_with_options(options).await?,
            outer_is_over: Some(self.scope.0.clone()),
        })
    }
}

impl Connector for SeaOrm {
    type Transaction = Open;
    type Error = DbErr;

    async fn begin(&self) -> Result<Open, DbErr> {
        Ok(Open {
            connection: self.0.begin().await?,
            scope: ScopeGuard(Arc::default()),
        })
    }

    async fn commit(open: Open) -> Result<(), DbErr> {
        // With a savepoint still open, SeaORM's commit would only release
        // that savepoint and report success, and the data would be lost.
        if Arc::strong_count(&open.scope.0) > 1 {
            return Err(Self::escaped(
                "a transaction from `begin` outlived the one around it; nothing was committed",
            ));
        }
        open.connection.commit().await
    }

    async fn rollback(open: Open) -> Result<(), DbErr> {
        open.connection.rollback().await
    }

    fn escaped(message: &'static str) -> DbErr {
        DbErr::Custom(message.to_owned())
    }
}

/// A transaction from SeaORM's `begin` on a [`Db`](crate::Db): a savepoint
/// inside `#[transactional]`, a transaction of its own outside.
///
/// Dropping it without `commit` rolls it back. A savepoint must end before
/// the transaction around it: otherwise neither is committed.
pub struct Transaction {
    connection: DatabaseTransaction,
    outer_is_over: Option<Arc<AtomicBool>>,
}

impl Transaction {
    pub(crate) fn top_level(connection: DatabaseTransaction) -> Self {
        Self {
            connection,
            outer_is_over: None,
        }
    }
}

#[async_trait]
impl TransactionSession for Transaction {
    async fn commit(self) -> Result<(), DbErr> {
        // The outer transaction has been given up; committing now would
        // write what is left of it.
        if let Some(over) = &self.outer_is_over {
            if over.load(Ordering::Acquire) {
                return Err(SeaOrm::escaped(
                    "the transaction around this one is over; nothing was committed",
                ));
            }
        }
        self.connection.commit().await
    }

    async fn rollback(self) -> Result<(), DbErr> {
        self.connection.rollback().await
    }
}

#[async_trait]
impl ConnectionTrait for Transaction {
    fn get_database_backend(&self) -> DbBackend {
        self.connection.get_database_backend()
    }

    async fn execute_raw(&self, statement: Statement) -> Result<ExecResult, DbErr> {
        self.connection.execute_raw(statement).await
    }

    async fn execute_unprepared(&self, sql: &str) -> Result<ExecResult, DbErr> {
        self.connection.execute_unprepared(sql).await
    }

    async fn query_one_raw(&self, statement: Statement) -> Result<Option<QueryResult>, DbErr> {
        self.connection.query_one_raw(statement).await
    }

    async fn query_all_raw(&self, statement: Statement) -> Result<Vec<QueryResult>, DbErr> {
        self.connection.query_all_raw(statement).await
    }

    fn support_returning(&self) -> bool {
        self.connection.support_returning()
    }

    fn is_mock_connection(&self) -> bool {
        self.connection.is_mock_connection()
    }
}

#[async_trait]
impl TransactionTrait for Transaction {
    type Transaction = Transaction;

    async fn begin(&self) -> Result<Transaction, DbErr> {
        self.begin_with_options(TransactionOptions::default()).await
    }

    async fn begin_with_config(
        &self,
        isolation_level: Option<IsolationLevel>,
        access_mode: Option<AccessMode>,
    ) -> Result<Transaction, DbErr> {
        self.begin_with_options(TransactionOptions {
            isolation_level,
            access_mode,
            sqlite_transaction_mode: None,
        })
        .await
    }

    async fn begin_with_options(&self, options: TransactionOptions) -> Result<Transaction, DbErr> {
        Ok(Transaction {
            connection: self.connection.begin_with_options(options).await?,
            outer_is_over: self.outer_is_over.clone(),
        })
    }

    async fn transaction<F, T, E>(&self, callback: F) -> Result<T, TransactionError<E>>
    where
        F: for<'c> FnOnce(&'c Transaction) -> Callback<'c, T, E> + Send,
        T: Send,
        E: Display + Debug + Send,
    {
        run_callback(self.begin().await?, callback).await
    }

    async fn transaction_with_config<F, T, E>(
        &self,
        callback: F,
        isolation_level: Option<IsolationLevel>,
        access_mode: Option<AccessMode>,
    ) -> Result<T, TransactionError<E>>
    where
        F: for<'c> FnOnce(&'c Transaction) -> Callback<'c, T, E> + Send,
        T: Send,
        E: Display + Debug + Send,
    {
        let transaction = self.begin_with_config(isolation_level, access_mode).await?;
        run_callback(transaction, callback).await
    }
}

/// What a closure given to SeaORM's `transaction` returns.
pub(crate) type Callback<'c, T, E> = Pin<Box<dyn Future<Output = Result<T, E>> + Send + 'c>>;

pub(crate) async fn run_callback<F, T, E>(
    transaction: Transaction,
    callback: F,
) -> Result<T, TransactionError<E>>
where
    F: for<'c> FnOnce(&'c Transaction) -> Callback<'c, T, E> + Send,
    T: Send,
    E: Display + Debug + Send,
{
    match callback(&transaction).await {
        Ok(value) => {
            transaction.commit().await?;
            Ok(value)
        }
        Err(error) => {
            transaction.rollback().await?;
            Err(TransactionError::Transaction(error))
        }
    }
}
