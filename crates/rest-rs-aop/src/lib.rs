//! Aspects: behaviour that wraps a method call from the outside, such as
//! timing it, logging it or running it in a transaction.
//!
//! Nothing here knows about HTTP or dependency injection. Applications use
//! it through `rest-rs`.

#![forbid(unsafe_code)]

mod outcome;
mod retry;

use std::fmt;
use std::future::Future;
use std::sync::Arc;
use std::time::Instant;

/// Where an [`Aspect`] is running, and how to judge the outcome.
///
/// `T` is the return type of the wrapped method.
pub struct JoinPoint<T> {
    /// The type whose method is being called, e.g. `"todo::todos::TodoService"`.
    pub target: &'static str,
    /// The method name, e.g. `"create"`.
    pub method: &'static str,
    failed: fn(&T) -> bool,
}

impl<T> JoinPoint<T> {
    #[doc(hidden)]
    pub fn new(target: &'static str, method: &'static str, failed: fn(&T) -> bool) -> Self {
        Self {
            target,
            method,
            failed,
        }
    }

    /// Whether `output` is a failure: `true` exactly when the wrapped method
    /// returns a `Result` and `output` is its `Err`.
    ///
    /// This is what lets an aspect commit or roll back, count errors, and so on.
    pub fn failed(&self, output: &T) -> bool {
        (self.failed)(output)
    }
}

impl<T> Clone for JoinPoint<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Copy for JoinPoint<T> {}

impl<T> fmt::Debug for JoinPoint<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}::{}", self.target, self.method)
    }
}

/// Cross-cutting behaviour wrapped around a method call (AOP "around advice").
///
/// Attach an aspect to any `async` method with `#[around(..)]`.
/// The call is woven in at compile time: there is no proxy and no reflection.
///
/// ```
/// use std::future::Future;
/// use std::sync::atomic::{AtomicU64, Ordering};
/// use rest_rs::prelude::*;
///
/// /// Counts calls and failures.
/// #[derive(Default)]
/// pub struct Metrics {
///     calls: AtomicU64,
///     failures: AtomicU64,
/// }
///
/// impl Aspect for Metrics {
///     async fn around<T, F>(&self, point: JoinPoint<T>, call: F) -> T
///     where
///         F: Future<Output = T> + Send,
///         T: Send,
///     {
///         self.calls.fetch_add(1, Ordering::Relaxed);
///         let output = call.await;
///         if point.failed(&output) {
///             self.failures.fetch_add(1, Ordering::Relaxed);
///         }
///         output
///     }
/// }
/// ```
///
/// An aspect that needs dependencies is a normal provider held in a field:
/// `#[around(self.audit)]` where `audit: Arc<AuditAspect>`.
pub trait Aspect: Send + Sync {
    /// Run `call` (the original method body), adding behaviour before and after.
    fn around<T, F>(&self, point: JoinPoint<T>, call: F) -> impl Future<Output = T> + Send
    where
        F: Future<Output = T> + Send,
        T: Send;
}

impl<A: Aspect + ?Sized> Aspect for Arc<A> {
    fn around<T, F>(&self, point: JoinPoint<T>, call: F) -> impl Future<Output = T> + Send
    where
        F: Future<Output = T> + Send,
        T: Send,
    {
        (**self).around(point, call)
    }
}

/// A ready-made aspect: logs each call, how long it took and whether it
/// failed, at `debug` level.
pub struct Traced;

impl Aspect for Traced {
    async fn around<T, F>(&self, point: JoinPoint<T>, call: F) -> T
    where
        F: Future<Output = T> + Send,
        T: Send,
    {
        let started = Instant::now();
        let output = call.await;
        tracing::debug!(
            target_type = point.target,
            method = point.method,
            failed = point.failed(&output),
            elapsed_ms = started.elapsed().as_secs_f64() * 1000.0,
            "call"
        );
        output
    }
}

/// Support code for the macros. Not part of the public API.
#[doc(hidden)]
pub mod __private {
    pub use crate::outcome::{never_failed, returns_result, IsResult, NotAResult, Outcome};
    pub use crate::retry::{before_retry, retry_always};
}
