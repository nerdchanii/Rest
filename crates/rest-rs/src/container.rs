use std::any::{type_name, Any, TypeId};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::{Error, Injectable, Result};

/// Holds the singleton instances while the application is assembled.
///
/// It is only used at startup. Once the application is built, every
/// dependency is a plain `Arc<T>` field, so requests never touch it.
#[derive(Default)]
pub struct Container {
    /// Keyed by (owning module, provider type): each module owns its providers.
    instances: HashMap<(TypeId, TypeId), Arc<dyn Any + Send + Sync>>,
    resolving: Vec<((TypeId, TypeId), &'static str)>,
    modules: HashSet<TypeId>,
}

impl Container {
    pub(crate) fn new() -> Self {
        Self::default()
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

        let instance =
            Arc::new(built.map_err(|e| Error::internal(format!("failed to build `{name}`: {e}")))?);
        self.instances.insert(key, instance.clone());
        Ok(instance)
    }
}
