use std::future::Future;
use std::marker::PhantomData;
use std::sync::Arc;

use rest_rs_di::LifecycleHook;
use rest_rs_http::{App, Error, IntoResponse, Next, Request, Result, Router, Server};
use tokio::net::ToSocketAddrs;

use crate::openapi::Operation;
use crate::{Container, Module};

/// A fully wired application: every provider built, every route registered.
pub struct Application {
    router: Router,
    container: Container,
    hooks: Vec<LifecycleHook>,
    operations: Vec<Operation>,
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
            container: Container::default(),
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

    /// Serve an OpenAPI 3.1 description of every controller route at `path`.
    /// See [`crate::openapi`].
    pub fn openapi(mut self, path: &str, info: crate::openapi::Info) -> Self {
        // The document never changes after startup: serialize it once.
        let document = rest_rs_http::Response::json(&self.openapi_document(&info));
        let (headers, body) = (document.headers, document.body);
        self.router = self.router.get(path, move |_req: Request| {
            let mut response =
                rest_rs_http::Response::new(rest_rs_http::StatusCode::OK).with_body(body.clone());
            response.headers = headers.clone();
            async move { response }
        });
        self
    }

    /// Serve a Swagger UI page at `path` that shows the document served at
    /// `spec_path` (the path given to [`Application::openapi`]).
    ///
    /// The page loads Swagger UI from the `unpkg.com` CDN, so the browser
    /// needs internet access; nothing is bundled into your binary.
    pub fn swagger_ui(mut self, path: &str, spec_path: &str) -> Self {
        let page =
            rest_rs_http::Bytes::from(crate::openapi::swagger_ui("API documentation", spec_path));
        self.router = self.router.get(path, move |_req: Request| {
            let response = rest_rs_http::Response::html(page.clone());
            async move { response }
        });
        self
    }

    /// The provider `T` of module `N`, as the application wired it: for
    /// tests that call a service directly instead of going through HTTP.
    ///
    /// `N` is the module that lists `T` in its `providers(..)` (or imports
    /// it); naming a module that does not have `T` is a compile error.
    ///
    /// ```ignore
    /// let mut app = Application::create::<AppModule>().await?;
    /// let posts = app.provider::<PostModule, PostService>().await?;
    /// posts.create(&author, input).await?;
    /// ```
    pub async fn provider<N, T>(&mut self) -> Result<Arc<T>>
    where
        N: crate::Has<T>,
        T: ?Sized,
    {
        N::resolve(&mut self.container).await
    }

    /// The OpenAPI document as JSON, e.g. to write it to a file in a test.
    pub fn openapi_document(&self, info: &crate::openapi::Info) -> serde_json::Value {
        crate::openapi::document(info, &self.operations)
    }

    /// Finish without binding a port. Tests call [`App::handle`] on the result.
    ///
    /// `on_shutdown` hooks do not run for an app built this way; use
    /// [`Application::build_with_shutdown`] when they matter.
    pub fn build(self) -> Result<App> {
        self.router.build()
    }

    /// Like [`Application::build`], and also returns the handle that runs
    /// the `on_shutdown` hooks: for tests of providers that start
    /// background work or hold connections.
    ///
    /// ```ignore
    /// let (app, shutdown) = Application::create::<AppModule>().await?.build_with_shutdown()?;
    /// // ... app.handle(..) ...
    /// shutdown.run().await;
    /// ```
    pub fn build_with_shutdown(self) -> Result<(App, Shutdown)> {
        Ok((self.router.build()?, Shutdown { hooks: self.hooks }))
    }

    /// Serve until Ctrl-C or `SIGTERM`, let in-flight requests finish, then
    /// run the `on_shutdown` lifecycle hooks (last registered first).
    pub async fn listen(self, addr: impl ToSocketAddrs) -> Result<()> {
        let served = match self.router.build() {
            Ok(app) => (self.configure_server)(Server::new(app)).listen(addr).await,
            // What `on_start` opened is still released.
            Err(error) => Err(error),
        };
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
    pub fn override_with<T: ?Sized + Send + Sync + 'static>(mut self, instance: Arc<T>) -> Self {
        self.container.set_override(instance);
        self
    }

    /// Build the application.
    pub async fn create(mut self) -> Result<Application> {
        let mut router = Router::new();
        M::register(&mut self.container, &mut router).await?;
        router.check()?;
        if let Some(unused) = self.container.unused_overrides().first() {
            return Err(Error::internal(format!(
                "the override for `{unused}` is never injected: nothing in the application \
                 asks for that type. To replace a trait binding, name the trait: \
                 `override_with::<dyn Trait>(Arc::new(..))`"
            )));
        }
        let hooks = self.container.take_hooks();
        let operations = self.container.take_records::<Operation>();
        for (started, hook) in hooks.iter().enumerate() {
            if let Err(error) = hook.start().await {
                // Providers that did start get to release what they opened.
                for hook in hooks[..started].iter().rev() {
                    hook.shutdown().await;
                }
                return Err(error);
            }
        }
        Ok(Application {
            router,
            container: self.container,
            hooks,
            operations,
            configure_server: Box::new(|server| server),
        })
    }
}

/// Runs the `on_shutdown` lifecycle hooks of an application built with
/// [`Application::build_with_shutdown`].
pub struct Shutdown {
    hooks: Vec<LifecycleHook>,
}

impl Shutdown {
    /// Run every `on_shutdown` hook, last registered first.
    pub async fn run(self) {
        for hook in self.hooks.iter().rev() {
            hook.shutdown().await;
        }
    }
}
