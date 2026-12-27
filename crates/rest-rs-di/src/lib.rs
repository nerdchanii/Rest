//! Dependency injection that the compiler checks.
//!
//! A module `M` *has* a provider `T` when `M: Has<T>`. The macros of
//! `rest-rs` write those impls from `providers(..)`, `binds(..)` and
//! `imports(..)`, so a missing provider is a trait bound that does not hold:
//! a compile error. At startup the [`Container`] builds each provider once.
//!
//! Nothing here knows about HTTP. Applications use it through `rest-rs`.

#![forbid(unsafe_code)]

mod container;
mod lifecycle;

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use rest_rs_error::Result;

pub use container::Container;
#[doc(hidden)]
pub use container::LifecycleHook;
pub use lifecycle::Lifecycle;

/// A boxed future used while the application is being assembled at startup.
pub type BootFuture<'a, T> = Pin<Box<dyn Future<Output = T> + 'a>>;

/// A type that can be constructed from the providers visible in module `M`.
///
/// Implemented by `#[injectable]`; do not implement it by hand.
#[diagnostic::on_unimplemented(
    message = "`{Self}` cannot be injected",
    note = "add `#[injectable]` to `{Self}` (on the struct, or on an `impl` block with a `new` constructor)"
)]
pub trait Injectable<M>: Sized + Send + Sync + 'static {
    #[doc(hidden)]
    fn build(container: &mut Container) -> impl Future<Output = Result<Self>>;
}

/// Module `Self` can supply a `T`: it provides it, binds it, or imports it.
///
/// Implemented by `#[module]`; do not implement it by hand.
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
/// Implemented by `#[module]`; do not implement it by hand.
#[diagnostic::on_unimplemented(
    message = "`{T}` is not exported by module `{Self}`",
    note = "add `{T}` to `exports(...)` of `{Self}`"
)]
pub trait Exports<T: ?Sized>: Has<T> {}

/// Support code for the macros. Not part of the public API.
#[doc(hidden)]
pub mod __private {
    use super::*;

    /// What an injectable `new` may return: `Self`, or a `Result` of it.
    pub trait Built<T> {
        fn built(self) -> Result<T>;
    }

    impl<T> Built<T> for T {
        fn built(self) -> Result<T> {
            Ok(self)
        }
    }

    impl<T, E: Into<rest_rs_error::Error>> Built<T> for ::core::result::Result<T, E> {
        fn built(self) -> Result<T> {
            self.map_err(Into::into)
        }
    }

    pub fn resolve_export<M: Exports<T>, T: ?Sized>(
        container: &mut Container,
    ) -> BootFuture<'_, Result<Arc<T>>> {
        <M as Has<T>>::resolve(container)
    }
}
