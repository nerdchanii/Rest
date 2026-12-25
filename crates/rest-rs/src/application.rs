use std::future::Future;
use std::marker::PhantomData;
use std::sync::Arc;

use rest_rs_http::{App, IntoResponse, Next, Request, Result, Router, Server};
use tokio::net::ToSocketAddrs;

use crate::container::LifecycleHook;
use crate::{Container, Module};

/// A fully wired application: every provider built, every route registered.
pub struct Application {
    router: Router,
    hooks: Vec<LifecycleHook>,
    configure_server: Box<dyn FnOnce(Server) -> Server + Send>,
}

impl Application {
    /// Build every provider of `M` and of the modules it imports, register
    /// all their controllers, and run the `on_start` lifecycle hooks.
    ///
    /// Missing providers are compile errors. What can still fail here —
    /// a constructor or `on_start` returning an error, a dependency cycle,
    /// conflicting routes — fails once, at startup, before any request is served.
    pub async fn create<M: Module>() -> Result<Self> {
        Self::builder::<M>().create().await
    }

    /// Like [`Application::create`], but lets you replace providers first.
    /// This is how tests swap a real dependency for a fake one.
    pub fn builder<M: Module>() -> ApplicationBuilder<M> {
        ApplicationBuilder {
            container: Container::new(),
            module: PhantomData,
        }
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

    /// Change the [`Server`] settings used by [`Application::listen`].
    ///
    /// ```ignore
    /// app.server(|server| server.shutdown_grace(Duration::from_secs(60)))
    /// ```
    pub fn server(mut self, configure: impl FnOnce(Server) -> Server + Send + 'static) -> Self {
        let previous = self.configure_server;
        self.configure_server = Box::new(move |server| configure(previous(server)));
        self
    }

    /// Finish without binding a port. Tests call [`App::handle`] on the result.
    ///
    /// `on_shutdown` hooks do not run for an app built this way.
    pub fn build(self) -> Result<App> {
        self.router.build()
    }

    /// Serve until Ctrl-C or `SIGTERM`, let in-flight requests finish, then
    /// run the `on_shutdown` lifecycle hooks (last registered first).
    pub async fn listen(self, addr: impl ToSocketAddrs) -> Result<()> {
        let app = self.router.build()?;
        let served = (self.configure_server)(Server::new(app)).listen(addr).await;
        for hook in self.hooks.iter().rev() {
            hook.shutdown().await;
        }
        served
    }
}

/// Returned by [`Application::builder`].
pub struct ApplicationBuilder<M> {
    container: Container,
    module: PhantomData<M>,
}

impl<M: Module> ApplicationBuilder<M> {
    /// Use `instance` wherever `T` is injected, instead of building the real one.
    ///
    /// `T` is the injected type: a provider (`TodoService`) or a bound trait
    /// object (`dyn TodoRepository`).
    ///
    /// ```ignore
    /// let app = Application::builder::<AppModule>()
    ///     .override_with::<dyn TodoRepository>(Arc::new(FakeTodoRepository::default()))
    ///     .create()
    ///     .await?
    ///     .build()?;
    /// ```
    pub fn override_with<T: ?Sized + 'static>(mut self, instance: Arc<T>) -> Self {
        self.container.set_override(instance);
        self
    }

    /// Build the application.
    pub async fn create(mut self) -> Result<Application> {
        let mut router = Router::new();
        M::register(&mut self.container, &mut router).await?;
        let hooks = self.container.take_hooks();
        for hook in &hooks {
            hook.start().await?;
        }
        Ok(Application {
            router,
            hooks,
            configure_server: Box::new(|server| server),
        })
    }
}
