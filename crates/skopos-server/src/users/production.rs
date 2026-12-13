//! The settings store in production. Package F2 replaces this body with the store in the pod's
//! namespace, its timed save and its size limit (and adds its files under
//! `users/production/`). Until then settings live in memory and end with the process.

use std::sync::Arc;

use super::settings::{MemorySettingsStore, SettingsStore};
use crate::production::{ProductionEnv, StartError};
use crate::readiness::GATE_SETTINGS;

pub async fn settings_store(env: &ProductionEnv) -> Result<Arc<dyn SettingsStore>, StartError> {
    env.readiness.gate(GATE_SETTINGS).set_ready();
    Ok(Arc::new(MemorySettingsStore::new()))
}
