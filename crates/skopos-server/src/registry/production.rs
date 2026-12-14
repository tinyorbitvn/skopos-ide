//! The registry's store in production. Package F1 replaces this body with the Secret store of
//! the pod's namespace (and adds its files under `registry/production/`). Until then a pod has
//! an empty registry, and a run outside a pod may read a folder.

use std::collections::BTreeMap;
use std::sync::Arc;

use super::dev_folder::read_dev_folder;
use super::memory::MemoryClusterStore;
use super::ClusterStore;
use crate::production::{ProductionEnv, StartError, DEV_REGISTRY_ENV};
use crate::readiness::GATE_REGISTRY;

pub async fn cluster_store(env: &ProductionEnv) -> Result<Arc<dyn ClusterStore>, StartError> {
    let gate = env.readiness.gate(GATE_REGISTRY);
    // Read once, before the server listens.
    let entries = match (&env.namespace, &env.dev_registry) {
        (None, Some(folder)) => read_dev_folder(folder).map_err(|error| {
            StartError::new(
                GATE_REGISTRY,
                format!(
                    "cannot read {DEV_REGISTRY_ENV} ({}): {}",
                    folder.display(),
                    error.kind()
                ),
            )
        })?,
        (Some(_), Some(_)) => {
            tracing::warn!("{DEV_REGISTRY_ENV} is ignored in a pod");
            BTreeMap::new()
        }
        (_, None) => BTreeMap::new(),
    };
    gate.set_ready();
    Ok(Arc::new(MemoryClusterStore::new(entries)))
}
