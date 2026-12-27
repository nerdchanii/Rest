//! `rest_rs` — a modular backend framework on top of [`rest_rs_http`].
//!
//! Applications are built from a few attribute macros:
//!
//! * [`injectable`] — a provider whose dependencies are injected
//! * [`controller`] — an `impl` block whose methods are HTTP routes
//! * [`module`] — groups providers and controllers, and declares what it
//!   imports from and exports to other modules
//! * [`around`] — wraps a method in an [`Aspect`] (AOP)
//!
//! The dependency graph is checked **at compile time**: using a provider that
//! a module neither provides nor imports is a compile error that names the
//! missing type and the module.
//!
//! ```
//! use std::sync::Arc;
//! use rest_rs::prelude::*;
//!
//! #[injectable]
//! pub struct GreetService;
//!
//! impl GreetService {
//!     fn greet(&self, name: &str) -> String {
//!         format!("hello, {name}")
//!     }
//! }
//!
//! #[injectable]
//! pub struct GreetController {
//!     service: Arc<GreetService>,
//! }
//!
//! #[controller("/greet")]
//! impl GreetController {
//!     #[get("/{name}")]
//!     async fn greet(&self, #[param] name: String) -> String {
//!         self.service.greet(&name)
//!     }
//! }
//!
//! #[module(providers(GreetService), controllers(GreetController))]
//! pub struct AppModule;
//!
//! # async fn run() -> rest_rs::Result<()> {
//! Application::create::<AppModule>().await?.listen("127.0.0.1:3000").await
//! # }
//! ```
//!
//! The guide lives in the repository's `docs/` folder.

#![forbid(unsafe_code)]

mod application;
mod aspect;
#[cfg(feature = "auth")]
pub mod auth;
pub mod cache;
mod container;
#[cfg(feature = "sqlx")]
pub mod db;
pub mod env;
pub mod openapi;
pub mod page;
pub mod schedule;
pub mod validation;

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

pub use application::{Application, ApplicationBuilder, Shutdown};
pub use aspect::{Aspect, JoinPoint, Traced};
/// Lets a trait have `async fn` and still be used as `Arc<dyn Trait>`.
/// Put it on the trait and on each `impl` of it.
pub use async_trait::async_trait;
pub use container::Container;
pub use openapi::Schema;
pub use rest_rs_http as http;
#[cfg(feature = "tls")]
pub use rest_rs_http::tls;
#[cfg(feature = "tower")]
pub use rest_rs_http::tower;
pub use rest_rs_http::try_blocking;
#[cfg(feature = "ws")]
pub use rest_rs_http::ws;
pub use rest_rs_http::{
    blocking, files, health, metrics, multipart, sse, stream, trace, Cookie, SameSite,
};
pub use rest_rs_http::{
    middleware, App, Error, IntoResponse, Json, Method, Next, Request, Response, Result, Router,
    Server, StatusCode,
};
#[cfg(feature = "sqlx")]
pub use rest_rs_macros::transactional;
pub use rest_rs_macros::{around, controller, injectable, module, retry, Schema, Validate};
pub use validation::{Validate, ValidationErrors};

/// A boxed future used while the application is being assembled at startup.
pub type BootFuture<'a, T> = Pin<Box<dyn Future<Output = T> + 'a>>;

/// Everything an application file usually needs.
pub mod prelude {
    pub use crate::page::{Page, PageQuery};
    #[cfg(feature = "sqlx")]
    pub use crate::transactional;
    pub use crate::{
        around, async_trait, controller, injectable, module, retry, Application, Aspect, Error,
        FromRequest, Guard, Interceptor, IntoResponse, JoinPoint, Json, Lifecycle, Method, Next,
        Provide, Request, Response, Result, Schema, StatusCode, Traced, Validate, ValidationErrors,
    };
    pub use crate::{blocking, try_blocking};
}

/// A type that can be constructed from the providers visible in module `M`.
///
/// Implemented by [`injectable`]; do not implement it by hand.
#[diagnostic::on_unimplemented(
    message = "`{Self}` cannot be injected",
    note = "add `#[injectable]` to `{Self}` (on the struct, or on an `impl` block with a `new` constructor)"
)]
pub trait Injectable<M>: Sized + Send + Sync + 'static {
    #[doc(hidden)]
    fn build(container: &mut Container) -> impl Future<Output = Result<Self>>;
}

/// A value built from the request alone, once per request.
///
/// Take it in a handler with `#[extract]`:
///
/// ```
/// use rest_rs::prelude::*;
///
/// pub struct Pagination {
///     pub page: u32,
///     pub size: u32,
/// }
///
/// impl FromRequest for Pagination {
///     async fn from_request(req: &mut Request) -> Result<Self> {
///         #[derive(serde::Deserialize)]
///         struct Raw {
///             page: Option<u32>,
///             size: Option<u32>,
///         }
///         let raw: Raw = req.query()?;
///         Ok(Self { page: raw.page.unwrap_or(1), size: raw.size.unwrap_or(20).min(100) })
///     }
/// }
/// ```
///
/// When building the value needs an injected dependency, use [`Provide`].
#[diagnostic::on_unimplemented(
    message = "`{Self}` cannot be built from a request",
    note = "implement `FromRequest` for `{Self}`, or use another source such as `#[ext]` or `#[from(self.field)]`"
)]
pub trait FromRequest: Sized {
    fn from_request(req: &mut Request) -> impl Future<Output = Result<Self>> + Send;
}

/// A provider that builds a `T` for each request, with access to its own
/// injected dependencies: a request-scoped value.
///
/// Take the value in a handler with `#[from(self.field)]`, where `field` is
/// the provider injected into the controller:
///
/// ```ignore
/// impl Provide<CurrentUser> for AuthService {
///     async fn provide(&self, req: &mut Request) -> Result<CurrentUser> {
///         let token = req.bearer_token().ok_or_else(|| Error::unauthorized("missing token"))?;
///         self.users.find_by_token(token).await
///     }
/// }
///
/// #[get("/me")]
/// async fn me(&self, #[from(self.auth)] user: CurrentUser) -> Json<CurrentUser> { Json(user) }
/// ```
#[diagnostic::on_unimplemented(
    message = "`{Self}` does not provide `{T}` for a request",
    note = "implement `Provide<{T}>` for `{Self}`"
)]
pub trait Provide<T>: Send + Sync {
    fn provide(&self, req: &mut Request) -> impl Future<Output = Result<T>> + Send;
}

/// Module `Self` can supply a `T`: it provides it, binds it, or imports it.
///
/// Implemented by [`module`]; do not implement it by hand.
#[diagnostic::on_unimplemented(
    message = "`{T}` is not available in module `{Self}`",
    label = "this needs `{T}`, which `{Self}` neither provides nor imports",
    note = "add `{T}` to `providers(...)` of `{Self}`, or import it from the module that exports it: `imports(ThatModule::{{{T}}})`",
    note = "for a trait object, bind an implementation: `binds(dyn Trait => Implementation)`"
)]
pub trait Has<T: ?Sized>: 'static {
    #[doc(hidden)]
    fn resolve(container: &mut Container) -> BootFuture<'_, Result<Arc<T>>>;
}

/// Module `Self` lets other modules import `T`.
///
/// Implemented by [`module`]; do not implement it by hand.
#[diagnostic::on_unimplemented(
    message = "`{T}` is not exported by module `{Self}`",
    note = "add `{T}` to `exports(...)` of `{Self}`"
)]
pub trait Exports<T: ?Sized>: Has<T> {}

/// A group of providers and controllers. Implemented by [`module`].
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not a module",
    note = "add `#[module(...)]` to `{Self}`"
)]
pub trait Module: 'static {
    #[doc(hidden)]
    fn register<'a>(
        container: &'a mut Container,
        router: &'a mut Router,
    ) -> BootFuture<'a, Result<()>>;
}

/// A set of routes backed by an injectable struct. Implemented by [`controller`].
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not a controller",
    note = "add `#[controller(\"/path\")]` to an `impl {Self}` block"
)]
pub trait Controller<M>: Sized {
    #[doc(hidden)]
    fn mount(
        this: Arc<Self>,
        container: &mut Container,
        router: &mut Router,
    ) -> impl Future<Output = Result<()>>;
}

/// Decides whether a request may reach a route.
///
/// A guard is a normal provider: mark it `#[injectable]`, list it in a module,
/// and attach it with `#[guard(MyGuard)]` on a route or
/// `#[controller("/path", guard(MyGuard))]` on a whole controller.
/// Return an [`Error`] to reject; use [`Request::insert`] to pass data on.
///
/// ```
/// use rest_rs::prelude::*;
///
/// #[injectable]
/// pub struct ApiKeyGuard;
///
/// impl Guard for ApiKeyGuard {
///     async fn check(&self, req: &mut Request) -> Result<()> {
///         match req.header("x-api-key") {
///             Some("secret") => Ok(()),
///             _ => Err(Error::unauthorized("invalid api key")),
///         }
///     }
/// }
/// ```
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not a guard",
    note = "implement `rest_rs::Guard` for `{Self}`"
)]
pub trait Guard: Send + Sync + 'static {
    fn check(&self, req: &mut Request) -> impl Future<Output = Result<()>> + Send;
}

/// Runs code around a route handler: before it, after it, or instead of it.
///
/// An interceptor is a normal provider, so it can have injected dependencies.
/// Attach it with `#[intercept(MyInterceptor)]` on a route or
/// `#[controller("/path", intercept(MyInterceptor))]` on a whole controller.
/// Interceptors run after guards, outermost first.
///
/// ```
/// use rest_rs::prelude::*;
///
/// #[injectable]
/// pub struct NoStore;
///
/// impl Interceptor for NoStore {
///     async fn intercept(&self, req: Request, next: Next) -> Response {
///         let mut response = next.run(req).await;
///         response.headers.insert("cache-control", "no-store".parse().unwrap());
///         response
///     }
/// }
/// ```
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not an interceptor",
    note = "implement `rest_rs::Interceptor` for `{Self}`"
)]
pub trait Interceptor: Send + Sync + 'static {
    fn intercept(&self, req: Request, next: Next) -> impl Future<Output = Response> + Send;
}

/// Start and shutdown callbacks for a provider.
///
/// Implement it on a provider and list the provider in the module's
/// `lifecycle(...)` option. Both methods are optional.
///
/// * `on_start` runs once after every provider is built and before the app
///   serves requests. An error stops startup.
/// * `on_shutdown` runs after the server has stopped and in-flight requests
///   have finished, in reverse order of registration. Use it to flush
///   buffers and close connections.
///
/// ```
/// use rest_rs::prelude::*;
///
/// #[injectable]
/// pub struct Database;
///
/// impl Lifecycle for Database {
///     async fn on_start(&self) -> Result<()> {
///         // e.g. run migrations, check the connection
///         Ok(())
///     }
///
///     async fn on_shutdown(&self) {
///         // e.g. close the pool
///     }
/// }
///
/// #[module(providers(Database), lifecycle(Database))]
/// pub struct DatabaseModule;
/// ```
#[diagnostic::on_unimplemented(
    message = "`{Self}` has no lifecycle hooks",
    note = "implement `rest_rs::Lifecycle` for `{Self}`, or remove it from `lifecycle(...)`"
)]
pub trait Lifecycle: Send + Sync + 'static {
    /// Runs once before the application serves requests.
    fn on_start(&self) -> impl Future<Output = Result<()>> + Send {
        async { Ok(()) }
    }

    /// Runs once after the server has stopped.
    fn on_shutdown(&self) -> impl Future<Output = ()> + Send {
        async {}
    }
}

/// Support code for the macros. Not part of the public API.
#[doc(hidden)]
pub mod __private {
    pub use serde_json;

    use super::*;

    pub use crate::aspect::never_failed;

    /// The schema of a path parameter read from the `Request` directly.
    pub fn string_schema() -> serde_json::Value {
        serde_json::json!({ "type": "string" })
    }

    /// What an injectable `new` may return: `Self`, or a `Result` of it.
    pub trait Built<T> {
        fn built(self) -> crate::Result<T>;
    }

    impl<T> Built<T> for T {
        fn built(self) -> crate::Result<T> {
            Ok(self)
        }
    }

    impl<T, E: Into<crate::Error>> Built<T> for ::core::result::Result<T, E> {
        fn built(self) -> crate::Result<T> {
            self.map_err(Into::into)
        }
    }

    /// Implemented by every `Result`: what `#[transactional]` needs.
    #[diagnostic::on_unimplemented(
        message = "`#[transactional]` needs a method that returns `Result`, not `{Self}`",
        note = "`Err` is what rolls the transaction back; return `Result<T>`"
    )]
    pub trait IsResult {}

    impl<T, E> IsResult for ::core::result::Result<T, E> {}

    /// Passes the future through; exists for the error message above.
    pub fn returns_result<F>(future: F) -> F
    where
        F: ::core::future::Future,
        F::Output: IsResult,
    {
        future
    }

    /// Tells whether a method's output is a failure, whatever name its
    /// `Result` type goes by.
    pub struct Outcome<'a, T>(pub &'a T);

    /// Chosen for `Result`s (aliases included): inherent methods win.
    impl<T, E> Outcome<'_, ::core::result::Result<T, E>> {
        pub fn failed(&self) -> bool {
            self.0.is_err()
        }
    }

    /// The fallback: any other output is not a failure.
    pub trait NotAResult {
        fn failed(&self) -> bool {
            false
        }
    }

    impl<T> NotAResult for Outcome<'_, T> {}

    /// Always retry. The default `when` of `#[retry]`.
    pub fn retry_always<E>(_error: &E) -> bool {
        true
    }

    /// Log a failed attempt and wait before the next one. The wait doubles
    /// with every attempt and is capped at 30 seconds.
    pub async fn before_retry<E: std::fmt::Debug>(
        method: &'static str,
        attempt: u32,
        delay_ms: u64,
        error: &E,
    ) {
        let delay = delay_ms
            .saturating_mul(1u64 << (attempt - 1).min(16))
            .min(30_000);
        tracing::warn!(method, attempt, delay_ms = delay, error = ?error, "attempt failed; retrying");
        if delay > 0 {
            tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
        }
    }

    pub fn resolve_export<M: Exports<T>, T: ?Sized>(
        container: &mut Container,
    ) -> BootFuture<'_, Result<Arc<T>>> {
        <M as Has<T>>::resolve(container)
    }
}
