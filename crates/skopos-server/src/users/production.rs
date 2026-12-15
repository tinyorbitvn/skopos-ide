//! The settings store in production: one ConfigMap per person in the pod's namespace
//! (`production/store.rs`, its layout in `production/configmap.rs`), or memory outside a pod,
//! where settings end with the process. The timed save and the size limit are `Users`' own
//! (`Users::save_changed_settings`), whatever the store.

pub mod configmap;
pub mod store;

use std::sync::Arc;

use self::store::ConfigMapSettingsStore;
use super::settings::{MemorySettingsStore, SettingsStore};
use crate::production::{ProductionEnv, StartError};
use crate::readiness::GATE_SETTINGS;
use crate::sessions::production::pod_client::{build_pod_client, pod_target, StoreTimings};

/// The part's name in a [`StartError`] and in the line that says the settings stay in memory.
pub const SETTINGS_PART: &str = "settings";

/// In a pod (its namespace and its API server both known): the ConfigMap store, its probe on
/// the production parts' tasks, and the `settings` gate pending until the namespace was read
/// once. Elsewhere: the memory store, and the gate ready at once.
pub async fn settings_store(env: &ProductionEnv) -> Result<Arc<dyn SettingsStore>, StartError> {
    let gate = env.readiness.gate(GATE_SETTINGS);
    let Some((namespace, in_cluster)) = pod_target(env, SETTINGS_PART) else {
        gate.set_ready();
        return Ok(Arc::new(MemorySettingsStore::new()));
    };
    let client =
        build_pod_client(in_cluster).map_err(|message| StartError::new(SETTINGS_PART, message))?;
    let store = ConfigMapSettingsStore::new(client, namespace, StoreTimings::production(), gate);
    env.background.spawn(store.probe());
    Ok(Arc::new(store))
}
