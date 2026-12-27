//! How Diesel runs a transaction.

use std::num::NonZeroU32;

use deadpool::managed::{Object, Pool};
use diesel_async::{AsyncConnection, TransactionManager};

use rest_rs_tx::Connector;

use crate::{Connection, DbError};

pub(crate) struct Diesel<C: Connection>(pub(crate) Pool<C::Manager>);

impl<C: Connection> Clone for Diesel<C> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

/// A connection with an open transaction.
///
/// Diesel cannot roll back in `drop`, and the pool would keep the
/// connection, its transaction and its locks until someone asks for it. So
/// a transaction that was not ended closes its connection instead, which
/// makes the database roll back.
pub(crate) struct Open<C: Connection> {
    /// `None` once the transaction has ended.
    connection: Option<Object<C::Manager>>,
    depth: Option<NonZeroU32>,
}

impl<C: Connection> Open<C> {
    pub(crate) fn connection(&self) -> &C {
        self.connection.as_ref().expect("the transaction is open")
    }

    pub(crate) fn connection_mut(&mut self) -> &mut C {
        self.connection.as_mut().expect("the transaction is open")
    }

    /// Give the connection back to the pool.
    fn ended(mut self) {
        self.connection = None;
    }
}

impl<C: Connection> Drop for Open<C> {
    fn drop(&mut self) {
        if let Some(connection) = self.connection.take() {
            drop(Object::take(connection));
        }
    }
}

/// How many transactions and savepoints are open; `None` if that is no
/// longer known.
fn depth<C: AsyncConnection>(connection: &mut C) -> Option<NonZeroU32> {
    C::TransactionManager::transaction_manager_status_mut(connection)
        .transaction_depth()
        .ok()
        .flatten()
}

impl<C: Connection> Connector for Diesel<C> {
    type Transaction = Open<C>;
    type Error = DbError;

    async fn begin(&self) -> Result<Open<C>, DbError> {
        // Wrapped first: `BEGIN` may be cancelled half way.
        let mut open = Open {
            connection: Some(self.0.get().await?),
            depth: None,
        };
        let connection: &mut C = open.connection_mut();
        C::TransactionManager::begin_transaction(connection).await?;
        open.depth = depth(connection);
        Ok(open)
    }

    async fn commit(mut open: Open<C>) -> Result<(), DbError> {
        // A cancelled `conn.transaction(..)` leaves its savepoint open.
        // Diesel's commit would only release that and report success, and
        // the data would be lost.
        let expected = open.depth;
        let connection: &mut C = open.connection_mut();
        if depth(connection) != expected {
            return Err(Self::escaped(
                "a nested transaction was cancelled or left open; nothing was committed",
            ));
        }
        C::TransactionManager::commit_transaction(connection).await?;
        open.ended();
        Ok(())
    }

    async fn rollback(mut open: Open<C>) -> Result<(), DbError> {
        let expected = open.depth;
        let connection: &mut C = open.connection_mut();
        // With a savepoint left open, closing the connection (on drop) is
        // what rolls everything back.
        if depth(connection) == expected {
            C::TransactionManager::rollback_transaction(connection).await?;
            open.ended();
        }
        Ok(())
    }

    fn escaped(message: &'static str) -> DbError {
        DbError::Escaped(message)
    }
}
