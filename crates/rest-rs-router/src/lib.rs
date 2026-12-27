//! Routing: from a request to the handler registered for it, through the
//! middleware around it.
//!
//! A built [`App`] is a plain function from request to response. It opens no
//! port: `rest-rs-server` does that, and tests call [`App::handle`].

#![forbid(unsafe_code)]

use std::future::Future;
use std::panic::AssertUnwindSafe;
use std::sync::Arc;

use futures_util::FutureExt;
use http::{header, HeaderValue, Method, StatusCode};
use percent_encoding::percent_decode_str;

use rest_rs_error::{Error, Result};
use rest_rs_http_types::{BoxFuture, IntoResponse, Request, Response, DEFAULT_BODY_LIMIT};

type BoxHandler = Arc<dyn Fn(Request) -> BoxFuture<'static, Response> + Send + Sync>;
type BoxMiddleware = Arc<dyn Fn(Request, Next) -> BoxFuture<'static, Response> + Send + Sync>;

struct Chain {
    middleware: Vec<BoxMiddleware>,
    endpoint: BoxHandler,
}

/// The rest of the chain: the remaining middleware, then the route handler.
pub struct Next(NextKind);

enum NextKind {
    Chain { chain: Arc<Chain>, index: usize },
    Handler(Box<dyn FnOnce(Request) -> BoxFuture<'static, Response> + Send>),
}

impl Next {
    /// A `Next` that ends in `handler`. Used to wrap a single handler,
    /// e.g. by the interceptors of the `rest-rs` framework.
    pub fn new<H, Fut, R>(handler: H) -> Self
    where
        H: FnOnce(Request) -> Fut + Send + 'static,
        Fut: Future<Output = R> + Send + 'static,
        R: IntoResponse,
    {
        Next(NextKind::Handler(Box::new(move |req| {
            let future = handler(req);
            Box::pin(async move { future.await.into_response() })
        })))
    }

    /// Run the remaining middleware and the handler.
    pub async fn run(self, req: Request) -> Response {
        match self.0 {
            NextKind::Chain { chain, index } => match chain.middleware.get(index) {
                Some(middleware) => {
                    let next = Next(NextKind::Chain {
                        chain: chain.clone(),
                        index: index + 1,
                    });
                    middleware(req, next).await
                }
                None => (chain.endpoint)(req).await,
            },
            NextKind::Handler(handler) => handler(req).await,
        }
    }
}

fn wrap(middleware: Vec<BoxMiddleware>, endpoint: BoxHandler) -> BoxHandler {
    if middleware.is_empty() {
        return endpoint;
    }
    let chain = Arc::new(Chain {
        middleware,
        endpoint,
    });
    Arc::new(move |req| {
        Box::pin(
            Next(NextKind::Chain {
                chain: chain.clone(),
                index: 0,
            })
            .run(req),
        )
    })
}

struct Route {
    method: Method,
    path: String,
    handler: BoxHandler,
}

/// Collects routes and middleware; [`Router::build`] turns it into an [`App`].
///
/// Paths use `{name}` for a segment and `{*name}` for the rest of the path.
pub struct Router {
    routes: Vec<Route>,
    middleware: Vec<BoxMiddleware>,
    body_limit: usize,
    fallback: Option<BoxHandler>,
    /// Mistakes noticed while building up the router, reported by `build`.
    problems: Vec<String>,
}

impl Default for Router {
    fn default() -> Self {
        Self::new()
    }
}

macro_rules! method_shortcuts {
    ($($name:ident => $method:ident),*) => {
        $(
            #[doc = concat!("Register a `", stringify!($method), "` route.")]
            pub fn $name<H, Fut, R>(self, path: &str, handler: H) -> Self
            where
                H: Fn(Request) -> Fut + Send + Sync + 'static,
                Fut: Future<Output = R> + Send + 'static,
                R: IntoResponse,
            {
                self.route(Method::$method, path, handler)
            }
        )*
    };
}

impl Router {
    pub fn new() -> Self {
        Self {
            routes: Vec::new(),
            middleware: Vec::new(),
            body_limit: DEFAULT_BODY_LIMIT,
            fallback: None,
            problems: Vec::new(),
        }
    }

    method_shortcuts!(get => GET, post => POST, put => PUT, patch => PATCH, delete => DELETE);

    /// Register a route for any method.
    pub fn route<H, Fut, R>(mut self, method: Method, path: &str, handler: H) -> Self
    where
        H: Fn(Request) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = R> + Send + 'static,
        R: IntoResponse,
    {
        self.add(method, path, handler);
        self
    }

    /// Same as [`Router::route`], for `&mut` access.
    pub fn add<H, Fut, R>(&mut self, method: Method, path: &str, handler: H)
    where
        H: Fn(Request) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = R> + Send + 'static,
        R: IntoResponse,
    {
        let handler: BoxHandler = Arc::new(move |req| {
            let future = handler(req);
            Box::pin(recovering(async move { future.await.into_response() }))
        });
        self.routes.push(Route {
            method,
            path: join_paths("", path),
            handler,
        });
    }

    /// Add a middleware. Middleware run in the order they are added and also
    /// see requests that match no route.
    pub fn middleware<F, Fut, R>(mut self, middleware: F) -> Self
    where
        F: Fn(Request, Next) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = R> + Send + 'static,
        R: IntoResponse,
    {
        self.middleware.push(Arc::new(move |req, next| {
            let future = middleware(req, next);
            Box::pin(async move { future.await.into_response() })
        }));
        self
    }

    /// Mount another router under `prefix`. Its middleware apply only to its routes.
    ///
    /// A fallback or body limit set on the nested router would be lost:
    /// `build` reports that as an error. Set them on the outer router.
    pub fn nest(mut self, prefix: &str, child: Router) -> Self {
        if child.fallback.is_some() {
            self.problems.push(format!(
                "the router nested under `{prefix}` has a fallback, which nesting cannot keep; set the fallback on the outer router"
            ));
        }
        if child.body_limit != DEFAULT_BODY_LIMIT {
            self.problems.push(format!(
                "the router nested under `{prefix}` sets a body limit, which nesting cannot keep; set `body_limit` on the outer router"
            ));
        }
        self.problems.extend(child.problems);
        for route in child.routes {
            self.routes.push(Route {
                method: route.method,
                path: join_paths(prefix, &route.path),
                handler: wrap(child.middleware.clone(), route.handler),
            });
        }
        self
    }

    /// Maximum accepted request body size in bytes (default 2 MiB).
    pub fn body_limit(mut self, bytes: usize) -> Self {
        self.body_limit = bytes;
        self
    }

    /// Handle requests that match no route, instead of the default `404`.
    ///
    /// Useful for a custom "not found" body or for serving a single-page
    /// app's `index.html`. A known path with the wrong method still gets
    /// `405`. Middleware runs around the fallback like around any route.
    pub fn fallback<H, Fut, R>(mut self, handler: H) -> Self
    where
        H: Fn(Request) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = R> + Send + 'static,
        R: IntoResponse,
    {
        self.fallback = Some(Arc::new(move |req| {
            let response = handler(req);
            Box::pin(recovering(async move { response.await.into_response() }))
        }));
        self
    }

    /// Report what [`Router::build`] would refuse (conflicting or malformed
    /// routes), without consuming the router.
    pub fn check(&self) -> Result<()> {
        if let Some(problem) = self.problems.first() {
            return Err(Error::internal(format!("invalid router: {problem}")));
        }
        let mut methods: Vec<(&Method, matchit::Router<()>)> = Vec::new();
        for route in &self.routes {
            let index = match methods
                .iter()
                .position(|(method, _)| *method == route.method)
            {
                Some(index) => index,
                None => {
                    methods.push((&route.method, matchit::Router::new()));
                    methods.len() - 1
                }
            };
            methods[index]
                .1
                .insert(route.path.as_str(), ())
                .map_err(|e| {
                    Error::internal(format!(
                        "invalid route `{} {}`: {e}",
                        route.method, route.path
                    ))
                })?;
        }
        Ok(())
    }

    /// Validate all routes and produce the runnable [`App`].
    ///
    /// Conflicting or malformed routes are reported here, at startup,
    /// instead of misbehaving at request time.
    pub fn build(self) -> Result<App> {
        if let Some(problem) = self.problems.first() {
            return Err(Error::internal(format!("invalid router: {problem}")));
        }
        let mut methods: Vec<(Method, matchit::Router<Matched>)> = Vec::new();
        // Routes ending in `/{*rest}`, to also answer the bare prefix.
        let mut catch_alls = Vec::new();
        for route in self.routes {
            let index = match methods
                .iter()
                .position(|(method, _)| *method == route.method)
            {
                Some(index) => index,
                None => {
                    methods.push((route.method.clone(), matchit::Router::new()));
                    methods.len() - 1
                }
            };
            if let Some((prefix, name)) = route.path.rsplit_once("/{*") {
                if let Some(name) = name.strip_suffix('}') {
                    let prefix = if prefix.is_empty() { "/" } else { prefix };
                    let handler = route.handler.clone();
                    let name: Box<str> = name.into();
                    let with_empty_rest: BoxHandler = Arc::new(move |mut req: Request| {
                        req.push_param(name.clone(), "".into());
                        handler(req)
                    });
                    let pattern: Arc<str> = Arc::from(route.path.as_str());
                    catch_alls.push((index, prefix.to_owned(), (with_empty_rest, pattern)));
                }
            }
            methods[index]
                .1
                .insert(
                    route.path.as_str(),
                    (route.handler, Arc::from(route.path.as_str())),
                )
                .map_err(|e| {
                    Error::internal(format!(
                        "invalid route `{} {}`: {e}",
                        route.method, route.path
                    ))
                })?;
        }
        // `/assets/{*path}` also answers `/assets` and `/assets/`, with an
        // empty `path`. A route registered for the prefix itself wins.
        for (index, prefix, matched) in catch_alls {
            let _ = methods[index].1.insert(prefix, matched);
        }
        let table = Arc::new(RouteTable {
            methods,
            fallback: self.fallback,
        });
        let endpoint: BoxHandler = Arc::new(move |req| table.dispatch(req));
        Ok(App {
            handler: wrap(self.middleware, endpoint),
            body_limit: self.body_limit,
        })
    }
}

/// The values of a matched path's parameters, by name.
type PathParams = Vec<(Box<str>, Box<str>)>;

/// A route's handler and its pattern, e.g. `/todos/{id}`.
type Matched = (BoxHandler, Arc<str>);

struct RouteTable {
    methods: Vec<(Method, matchit::Router<Matched>)>,
    fallback: Option<BoxHandler>,
}

impl RouteTable {
    /// The handler and path parameters of the `method` route for `path`.
    fn find(&self, method: &Method, path: &str) -> Option<(Matched, PathParams)> {
        let matched = self
            .methods
            .iter()
            .find(|(candidate, _)| candidate == method)
            .and_then(|(_, router)| router.at(path).ok())?;
        let params = matched
            .params
            .iter()
            .map(|(key, value)| {
                (
                    key.into(),
                    percent_decode_str(value).decode_utf8_lossy().into(),
                )
            })
            .collect();
        Some((matched.value.clone(), params))
    }

    fn dispatch(&self, mut req: Request) -> BoxFuture<'static, Response> {
        let path = trim_trailing_slash(req.uri.path());
        let is_head = req.method == Method::HEAD;
        // `HEAD` is answered by the `GET` route, without the body. The
        // handler still sees the method the client sent.
        let found = self
            .find(&req.method, path)
            .or_else(|| is_head.then(|| self.find(&Method::GET, path)).flatten());

        if let Some(((handler, pattern), params)) = found {
            req.set_route(pattern, params);
            return handler(req);
        }

        let allowed: Vec<&str> = self
            .methods
            .iter()
            .filter(|(_, router)| router.at(path).is_ok())
            .map(|(method, _)| method.as_str())
            .collect();
        let response = if allowed.is_empty() {
            if let Some(fallback) = &self.fallback {
                return fallback(req);
            }
            Error::not_found("route not found").into_response()
        } else {
            let allow = HeaderValue::from_str(&allowed.join(", "))
                .expect("method names are valid header values");
            Error::new(StatusCode::METHOD_NOT_ALLOWED, "method not allowed")
                .into_response()
                .with_header(header::ALLOW, allow)
        };
        Box::pin(std::future::ready(response))
    }
}

/// The answer to a `HEAD` request: the headers `GET` would send, no body.
fn without_body(mut response: Response) -> Response {
    // Say how long the body would have been, as `GET` does.
    if !response.is_streaming() && !response.headers.contains_key(http::header::CONTENT_LENGTH) {
        response
            .headers
            .insert(http::header::CONTENT_LENGTH, response.body.len().into());
    }
    // Dropping a stream tells its producer nobody is listening.
    drop(response.take_stream());
    response.with_body(bytes::Bytes::new())
}

/// A built application: cheap to clone, safe to share.
#[derive(Clone)]
pub struct App {
    handler: BoxHandler,
    body_limit: usize,
}

impl App {
    /// The most body bytes a handler reads, from [`Router::body_limit`].
    #[doc(hidden)]
    pub fn body_limit(&self) -> usize {
        self.body_limit
    }

    /// Handle one request. Never fails and never panics: errors and handler
    /// panics both become responses. Use this directly in tests.
    pub async fn handle(&self, mut req: Request) -> Response {
        // Requests built by hand get the application's limit too.
        req.set_body_limit(self.body_limit);
        let is_head = req.method == Method::HEAD;
        // Handlers recover from their own panics; this catches one in a
        // middleware.
        let response = match AssertUnwindSafe((self.handler)(req)).catch_unwind().await {
            Ok(response) => response,
            Err(panic) => panic_response(panic),
        };
        // Last of all, so that `HEAD` gets the headers `GET` would have
        // been sent, whatever the middleware did to the response.
        if is_head {
            without_body(response)
        } else {
            response
        }
    }
}

/// Run a handler so that its panic becomes a `500` response where it
/// happened: the middleware around it (logging, metrics, headers) then
/// see that response like any other.
async fn recovering(handler: impl Future<Output = Response>) -> Response {
    match AssertUnwindSafe(handler).catch_unwind().await {
        Ok(response) => response,
        Err(panic) => panic_response(panic),
    }
}

fn panic_response(panic: Box<dyn std::any::Any + Send>) -> Response {
    let message = panic
        .downcast_ref::<&str>()
        .map(|message| message.to_string())
        .or_else(|| panic.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "unknown panic".to_owned());
    Error::internal(format!("handler panicked: {message}")).into_response()
}

fn trim_trailing_slash(path: &str) -> &str {
    if path.len() > 1 {
        path.strip_suffix('/').unwrap_or(path)
    } else {
        path
    }
}

/// Join two path fragments into a normalized `/a/b` form.
fn join_paths(prefix: &str, path: &str) -> String {
    let mut joined = String::with_capacity(prefix.len() + path.len() + 1);
    for part in [prefix, path] {
        let part = part.trim_matches('/');
        if !part.is_empty() {
            joined.push('/');
            joined.push_str(part);
        }
    }
    if joined.is_empty() {
        joined.push('/');
    }
    joined
}

#[cfg(test)]
mod tests {
    use super::join_paths;

    #[test]
    fn joins_and_normalizes() {
        assert_eq!(join_paths("", ""), "/");
        assert_eq!(join_paths("/users/", "/"), "/users");
        assert_eq!(join_paths("users", "{id}/"), "/users/{id}");
    }
}
