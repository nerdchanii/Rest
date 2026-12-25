use std::future::Future;
use std::sync::Arc;
use std::time::Instant;

/// Where an [`Aspect`] is running.
#[derive(Debug, Clone, Copy)]
pub struct JoinPoint {
    /// The type whose method is being called, e.g. `"todo::todos::TodoService"`.
    pub target: &'static str,
    /// The method name, e.g. `"create"`.
    pub method: &'static str,
}

/// Cross-cutting behaviour wrapped around a method call (AOP "around advice").
///
/// Attach an aspect to any `async` method with [`#[around(..)]`](crate::around).
/// The call is woven in at compile time: there is no proxy and no reflection.
///
/// ```
/// use std::future::Future;
/// use std::time::Instant;
/// use rest_rs::prelude::*;
///
/// pub struct Timed;
///
/// impl Aspect for Timed {
///     async fn around<T, F>(&self, point: JoinPoint, call: F) -> T
///     where
///         F: Future<Output = T> + Send,
///         T: Send,
///     {
///         let started = Instant::now();
///         let output = call.await;
///         println!("{}::{} took {:?}", point.target, point.method, started.elapsed());
///         output
///     }
/// }
///
/// pub struct ReportService;
///
/// impl ReportService {
///     #[around(Timed)]
///     pub async fn build(&self, year: u32) -> String {
///         format!("report for {year}")
///     }
/// }
/// ```
///
/// An aspect that needs dependencies is a normal provider held in a field:
/// `#[around(self.audit)]` where `audit: Arc<AuditAspect>`.
pub trait Aspect: Send + Sync {
    /// Run `call` (the original method body), adding behaviour before and after.
    fn around<T, F>(&self, point: JoinPoint, call: F) -> impl Future<Output = T> + Send
    where
        F: Future<Output = T> + Send,
        T: Send;
}

impl<A: Aspect + ?Sized> Aspect for Arc<A> {
    fn around<T, F>(&self, point: JoinPoint, call: F) -> impl Future<Output = T> + Send
    where
        F: Future<Output = T> + Send,
        T: Send,
    {
        (**self).around(point, call)
    }
}

/// A ready-made aspect: logs each call and how long it took, at `debug` level.
pub struct Traced;

impl Aspect for Traced {
    async fn around<T, F>(&self, point: JoinPoint, call: F) -> T
    where
        F: Future<Output = T> + Send,
        T: Send,
    {
        let started = Instant::now();
        let output = call.await;
        tracing::debug!(
            target_type = point.target,
            method = point.method,
            elapsed_ms = started.elapsed().as_secs_f64() * 1000.0,
            "call"
        );
        output
    }
}
