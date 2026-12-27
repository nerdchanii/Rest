use std::future::Future;

use rest_rs_error::Result;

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
