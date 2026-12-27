use std::future::Future;
use std::sync::Arc;

use rest_rs_di::{BootFuture, Container};
use rest_rs_http::{Result, Router};

/// A group of providers and controllers. Implemented by [`module`](macro@crate::module).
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

/// A set of routes backed by an injectable struct. Implemented by [`controller`](macro@crate::controller).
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
