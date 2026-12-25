use std::future::Future;

use rest_rs_http::{serve, App, IntoResponse, Next, Request, Result, Router};
use tokio::net::ToSocketAddrs;

use crate::{Container, Module};

/// A fully wired application: every provider built, every route registered.
pub struct Application {
    router: Router,
}

impl Application {
    /// Build every provider of `M` and of the modules it imports, and
    /// register all their controllers.
    ///
    /// Missing providers are compile errors. What can still fail here —
    /// a constructor returning an error, a dependency cycle, conflicting
    /// routes — fails once, at startup, before any request is served.
    pub async fn create<M: Module>() -> Result<Self> {
        let mut container = Container::new();
        let mut router = Router::new();
        M::register(&mut container, &mut router).await?;
        Ok(Self { router })
    }

    /// Add a global middleware. See [`Router::middleware`].
    pub fn middleware<F, Fut, R>(mut self, middleware: F) -> Self
    where
        F: Fn(Request, Next) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = R> + Send + 'static,
        R: IntoResponse,
    {
        self.router = self.router.middleware(middleware);
        self
    }

    /// Escape hatch to the underlying [`Router`], e.g. to add plain routes
    /// or change the body limit.
    pub fn configure(mut self, configure: impl FnOnce(Router) -> Router) -> Self {
        self.router = configure(self.router);
        self
    }

    /// Finish without binding a port. Tests call [`App::handle`] on the result.
    pub fn build(self) -> Result<App> {
        self.router.build()
    }

    /// Serve until Ctrl-C.
    pub async fn listen(self, addr: impl ToSocketAddrs) -> Result<()> {
        serve(addr, self.build()?).await
    }
}
