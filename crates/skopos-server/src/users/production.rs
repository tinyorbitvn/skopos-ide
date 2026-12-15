//! The settings store in production. Package F2 replaces this body with the store in the pod's
//! namespace (and adds its files under `users/production/`). Until then settings live in
//! memory and end with the process. The timed save and the size limit are `Users`' own
//! (`Users::save_changed_settings`), whatever the store.

pub mod configmap;
pub mod store;

use std::sync::Arc;

use super::settings::{MemorySettingsStore, SettingsStore};
use crate::production::{ProductionEnv, StartError};
use crate::readiness::GATE_SETTINGS;

pub async fn settings_store(env: &ProductionEnv) -> Result<Arc<dyn SettingsStore>, StartError> {
    env.readiness.gate(GATE_SETTINGS).set_ready();
    Ok(Arc::new(MemorySettingsStore::new()))
}
