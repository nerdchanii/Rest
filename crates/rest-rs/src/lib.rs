//! `rest_rs` — a modular backend framework on top of [`rest_rs_http`].
//!
//! Applications are built from three attribute macros:
//!
//! * [`injectable`] — a provider whose dependencies are injected
//! * [`controller`] — an `impl` block whose methods are HTTP routes
//! * [`module`] — groups providers and controllers, and declares what it
//!   imports from and exports to other modules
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

mod application;
mod container;

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

pub use application::Application;
pub use container::Container;
pub use rest_rs_http as http;
pub use rest_rs_http::{
    middleware, App, Error, IntoResponse, Json, Method, Next, Request, Response, Result, Router,
    StatusCode,
};
pub use rest_rs_macros::{controller, injectable, module};

/// A boxed future used while the application is being assembled at startup.
pub type BootFuture<'a, T> = Pin<Box<dyn Future<Output = T> + 'a>>;

/// Everything an application file usually needs.
pub mod prelude {
    pub use crate::{
        controller, injectable, module, Application, Error, Guard, IntoResponse, Json, Next,
        Request, Response, Result, StatusCode,
    };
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

/// Module `Self` can supply a `T`: it either provides it or imports it.
///
/// Implemented by [`module`]; do not implement it by hand.
#[diagnostic::on_unimplemented(
    message = "`{T}` is not available in module `{Self}`",
    label = "this needs `{T}`, which `{Self}` neither provides nor imports",
    note = "add `{T}` to `providers(...)` of `{Self}`, or import it from the module that exports it: `imports(ThatModule::{{{T}}})`"
)]
pub trait Has<T>: 'static {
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
pub trait Exports<T>: Has<T> {}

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

/// Support code for the macros. Not part of the public API.
#[doc(hidden)]
pub mod __private {
    use super::*;

    pub fn resolve_export<M: Exports<T>, T>(
        container: &mut Container,
    ) -> BootFuture<'_, Result<Arc<T>>> {
        <M as Has<T>>::resolve(container)
    }
}
