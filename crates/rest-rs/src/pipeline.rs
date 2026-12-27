use std::future::Future;

#[cfg(doc)]
use rest_rs_http::Error;
use rest_rs_http::{Next, Request, Response, Result};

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
