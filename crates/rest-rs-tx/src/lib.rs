//! What the database adapters of Rest.rs share. Applications use an adapter
//! (`rest-rs-db` for sqlx, `rest-rs-seaorm`, `rest-rs-diesel`), not this crate.
//!
//! An adapter says how its library begins, commits and rolls back, by
//! implementing [`Connector`]. [`Transactions`] does the rest: it keeps the
//! open transaction with the running task, so queries find it without being
//! passed anything, lets inner calls join the outer one, and rolls back on
//! `Err`, on a panic and on cancellation.
//!
//! Queries are not abstracted: every library keeps its own way to write
//! them.
//!
//! An adapter is a `Db` type with a `transaction` method that calls
//! [`Transactions::run`]. That method is all `#[transactional(self.db)]`
//! needs.

#![forbid(unsafe_code)]

use std::any::Any;
use std::future::Future;
use std::ops::{Deref, DerefMut};
use std::sync::Arc;

use tokio::sync::{Mutex, OwnedMutexGuard};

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

/// How a database library runs a transaction.
pub trait Connector: Send + Sync + 'static {
    /// An open transaction. Dropping it must roll it back.
    type Transaction: Send + 'static;
    type Error: std::error::Error + Send + Sync + 'static;

    fn begin(&self) -> impl Future<Output = Result<Self::Transaction, Self::Error>> + Send;

    fn commit(
        transaction: Self::Transaction,
    ) -> impl Future<Output = Result<(), Self::Error>> + Send;

    fn rollback(
        transaction: Self::Transaction,
    ) -> impl Future<Output = Result<(), Self::Error>> + Send;

    /// The error for a transaction that could not be committed because
    /// something still uses its connection.
    fn escaped(message: &'static str) -> Self::Error;
}

/// The transactions open in the current task, innermost first.
struct Scope {
    /// Which [`Transactions`] the transaction belongs to.
    owner: usize,
    /// An `Arc<Slot<C::Transaction>>`.
    slot: Arc<dyn Any + Send + Sync>,
    outer: Option<Arc<Scope>>,
}

type Slot<T> = Mutex<Option<T>>;

tokio::task_local! {
    static CURRENT: Arc<Scope>;
}

/// A [`Connector`] that knows about the current transaction. Clones share
/// their transactions; two separately created values never do.
pub struct Transactions<C> {
    connector: C,
    /// Identity of this value, shared by its clones.
    id: Arc<()>,
}

impl<C: Clone> Clone for Transactions<C> {
    fn clone(&self) -> Self {
        Self {
            connector: self.connector.clone(),
            id: self.id.clone(),
        }
    }
}

impl<C: Connector> Transactions<C> {
    pub fn new(connector: C) -> Self {
        Self {
            connector,
            id: Arc::new(()),
        }
    }

    pub fn connector(&self) -> &C {
        &self.connector
    }

    /// The transaction this task is in, or `None` outside of one. Waits
    /// while another query of the same transaction holds it.
    pub async fn current(&self) -> Option<Current<C::Transaction>> {
        let slot = self.slot()?;
        Some(Current(slot.lock_owned().await))
    }

    /// Run `work` in a transaction: commit if it returns `Ok`, roll back
    /// if it returns `Err` or panics. Inside a transaction of the same
    /// `Transactions`, `work` joins that one.
    pub async fn run<T, E, F>(&self, work: F) -> Result<T, E>
    where
        F: Future<Output = Result<T, E>>,
        E: From<C::Error>,
    {
        if self.slot().is_some() {
            return work.await;
        }

        let slot: Arc<Slot<C::Transaction>> =
            Arc::new(Mutex::new(Some(self.connector.begin().await?)));
        let scope = Arc::new(Scope {
            owner: self.key(),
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
                    "a connection outlived its transaction (moved to another task or stored?); rolling back"
                );
                return match outcome {
                    Err(error) => Err(error),
                    Ok(_) => Err(E::from(C::escaped(
                        "a connection outlived its transaction; nothing was committed",
                    ))),
                };
            }
        };
        match (transaction, outcome) {
            (Some(transaction), Ok(value)) => {
                C::commit(transaction).await?;
                Ok(value)
            }
            (Some(transaction), Err(error)) => {
                if let Err(rollback) = C::rollback(transaction).await {
                    tracing::error!(error = %rollback, "rollback failed");
                }
                Err(error)
            }
            (None, outcome) => outcome,
        }
    }

    fn key(&self) -> usize {
        Arc::as_ptr(&self.id) as usize
    }

    /// The slot of the innermost open transaction of this value.
    fn slot(&self) -> Option<Arc<Slot<C::Transaction>>> {
        let mut scope = CURRENT.try_with(Arc::clone).ok();
        while let Some(current) = scope {
            if current.owner == self.key() {
                return current.slot.clone().downcast().ok();
            }
            scope = current.outer.clone();
        }
        None
    }
}

/// Exclusive use of the current transaction, from [`Transactions::current`].
pub struct Current<T>(OwnedMutexGuard<Option<T>>);

impl<T> Deref for Current<T> {
    type Target = T;

    fn deref(&self) -> &T {
        self.0
            .as_ref()
            .expect("the transaction is open while its scope runs")
    }
}

impl<T> DerefMut for Current<T> {
    fn deref_mut(&mut self) -> &mut T {
        self.0
            .as_mut()
            .expect("the transaction is open while its scope runs")
    }
}
