use std::any::{type_name, Any, TypeId};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use rest_rs_http::BoxFuture;

use crate::{Error, Injectable, Lifecycle, Result};

/// Holds the singleton instances while the application is assembled.
///
/// It is only used at startup. Once the application is built, every
/// dependency is a plain `Arc<T>` field, so requests never touch it.
#[derive(Default)]
pub struct Container {
    /// Keyed by (owning module, provider type): each module owns its providers.
    instances: HashMap<(TypeId, TypeId), Arc<dyn Any + Send + Sync>>,
    /// Replacements keyed by the injected type; each value is an `Arc<T>`.
    overrides: HashMap<TypeId, Override>,
    resolving: Vec<((TypeId, TypeId), &'static str)>,
    modules: HashSet<TypeId>,
    hooks: Vec<LifecycleHook>,
    operations: Vec<crate::openapi::Operation>,
}

impl Container {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn set_override<T: ?Sized + Send + Sync + 'static>(&mut self, instance: Arc<T>) {
        self.overrides.insert(
            TypeId::of::<T>(),
            Override {
                instance: Box::new(instance),
                name: type_name::<T>(),
                used: AtomicBool::new(false),
            },
        );
    }

    /// Replacements nothing asked for: almost always a missing
    /// `::<dyn Trait>` on `override_with`, which would otherwise leave the
    /// test running against the real dependency.
    pub(crate) fn unused_overrides(&self) -> Vec<&'static str> {
        let mut unused: Vec<&'static str> = self
            .overrides
            .values()
            .filter(|replacement| !replacement.used.load(Ordering::Relaxed))
            .map(|replacement| replacement.name)
            .collect();
        unused.sort_unstable();
        unused
    }

    /// The replacement registered for `T`, if any.
    #[doc(hidden)]
    pub fn overridden<T: ?Sized + 'static>(&self) -> Option<Arc<T>> {
        let replacement = self.overrides.get(&TypeId::of::<T>())?;
        replacement.used.store(true, Ordering::Relaxed);
        replacement.instance.downcast_ref::<Arc<T>>().cloned()
    }

    /// Register the lifecycle hooks of a provider. Registering the same
    /// instance again (through another module) has no effect.
    #[doc(hidden)]
    pub fn add_lifecycle<T: Lifecycle>(&mut self, provider: Arc<T>) {
        let identity = Arc::as_ptr(&provider) as *const () as usize;
        if self.hooks.iter().any(|hook| hook.identity == identity) {
            return;
        }
        let (starting, stopping) = (provider.clone(), provider);
        self.hooks.push(LifecycleHook {
            identity,
            name: type_name::<T>(),
            start: Box::new(move || {
                let provider = starting.clone();
                Box::pin(async move { provider.on_start().await })
            }),
            shutdown: Box::new(move || {
                let provider = stopping.clone();
                Box::pin(async move { provider.on_shutdown().await })
            }),
        });
    }

    /// Record a route for the OpenAPI document. Called by `#[controller]`.
    #[doc(hidden)]
    pub fn add_operation(&mut self, operation: crate::openapi::Operation) {
        self.operations.push(operation);
    }

    pub(crate) fn take_operations(&mut self) -> Vec<crate::openapi::Operation> {
        std::mem::take(&mut self.operations)
    }

    pub(crate) fn take_hooks(&mut self) -> Vec<LifecycleHook> {
        std::mem::take(&mut self.hooks)
    }

    /// Returns `true` the first time a module is seen, so that a module
    /// imported from several places is only registered once.
    #[doc(hidden)]
    pub fn enter_module<M: 'static>(&mut self) -> bool {
        self.modules.insert(TypeId::of::<M>())
    }

    /// The instance of `T` owned by module `M`, building it on first use.
    #[doc(hidden)]
    pub async fn get_or_build<M: 'static, T: Injectable<M>>(&mut self) -> Result<Arc<T>> {
        if let Some(replacement) = self.overridden::<T>() {
            return Ok(replacement);
        }

        let key = (TypeId::of::<M>(), TypeId::of::<T>());
        if let Some(instance) = self.instances.get(&key) {
            let instance = instance.clone().downcast::<T>();
            return Ok(instance.expect("container entries are keyed by their own type"));
        }

        let name = type_name::<T>();
        if self
            .resolving
            .iter()
            .any(|(resolving, _)| *resolving == key)
        {
            let mut cycle: Vec<&str> = self.resolving.iter().map(|(_, name)| *name).collect();
            cycle.push(name);
            return Err(Error::internal(format!(
                "dependency cycle: {}",
                cycle.join(" -> ")
            )));
        }

        self.resolving.push((key, name));
        let built = T::build(self).await;
        self.resolving.pop();

        let instance = Arc::new(built.map_err(|e| {
            // The cause without its own "500 Internal Server Error: ",
            // which the error built here says already.
            let cause = e.to_string();
            let cause = cause
                .strip_prefix("500 Internal Server Error: ")
                .unwrap_or(&cause);
            Error::internal(format!("failed to build `{name}`: {cause}"))
        })?);
        self.instances.insert(key, instance.clone());
        Ok(instance)
    }
}

/// A replacement registered with `override_with`; `instance` is an `Arc<T>`.
struct Override {
    instance: Box<dyn Any + Send + Sync>,
    name: &'static str,
    used: AtomicBool,
}

/// The start and shutdown callbacks of one provider.
pub(crate) struct LifecycleHook {
    identity: usize,
    name: &'static str,
    start: Box<dyn Fn() -> BoxFuture<'static, Result<()>> + Send + Sync>,
    shutdown: Box<dyn Fn() -> BoxFuture<'static, ()> + Send + Sync>,
}

impl LifecycleHook {
    pub(crate) async fn start(&self) -> Result<()> {
        (self.start)()
            .await
            .map_err(|e| Error::internal(format!("`on_start` of `{}` failed: {e}", self.name)))
    }

    pub(crate) async fn shutdown(&self) {
        (self.shutdown)().await;
    }
}
