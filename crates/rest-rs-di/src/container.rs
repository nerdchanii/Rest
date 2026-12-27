use std::any::{type_name, Any, TypeId};
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use rest_rs_error::{Error, Result};

use crate::{Injectable, Lifecycle};

type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send>>;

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
    /// What modules left for the application, by type. See [`Container::record`].
    records: HashMap<TypeId, Box<dyn Any + Send + Sync>>,
}

impl Container {
    /// Hand out `instance` wherever `T` is injected.
    #[doc(hidden)]
    pub fn set_override<T: ?Sized + Send + Sync + 'static>(&mut self, instance: Arc<T>) {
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
    #[doc(hidden)]
    pub fn unused_overrides(&self) -> Vec<&'static str> {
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

    /// Leave `value` for whoever assembles the application, e.g. the
    /// description of a route. The container only keeps it: what it means
    /// is between the caller and [`Container::take_records`].
    #[doc(hidden)]
    pub fn record<T: Send + Sync + 'static>(&mut self, value: T) {
        let values = self
            .records
            .entry(TypeId::of::<T>())
            .or_insert_with(|| Box::new(Vec::<T>::new()));
        if let Some(values) = values.downcast_mut::<Vec<T>>() {
            values.push(value);
        }
    }

    /// Everything of type `T` that was recorded, in order.
    #[doc(hidden)]
    pub fn take_records<T: Send + Sync + 'static>(&mut self) -> Vec<T> {
        self.records
            .remove(&TypeId::of::<T>())
            .and_then(|values| values.downcast::<Vec<T>>().ok())
            .map_or_else(Vec::new, |values| *values)
    }

    /// The hooks registered so far, in order of registration.
    #[doc(hidden)]
    pub fn take_hooks(&mut self) -> Vec<LifecycleHook> {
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
#[doc(hidden)]
pub struct LifecycleHook {
    identity: usize,
    name: &'static str,
    start: Box<dyn Fn() -> BoxFuture<Result<()>> + Send + Sync>,
    shutdown: Box<dyn Fn() -> BoxFuture<()> + Send + Sync>,
}

impl LifecycleHook {
    pub async fn start(&self) -> Result<()> {
        (self.start)()
            .await
            .map_err(|e| Error::internal(format!("`on_start` of `{}` failed: {e}", self.name)))
    }

    pub async fn shutdown(&self) {
        (self.shutdown)().await;
    }
}

#[cfg(test)]
mod tests {
    use super::Container;

    #[test]
    fn records_are_kept_by_type_and_in_order() {
        let mut container = Container::default();
        container.record(1u8);
        container.record("route");
        container.record(2u8);
        assert_eq!(container.take_records::<u8>(), [1, 2]);
        assert_eq!(container.take_records::<&str>(), ["route"]);
        assert!(container.take_records::<u8>().is_empty(), "taken once");
        assert!(container.take_records::<u64>().is_empty());
    }
}
