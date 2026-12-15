//! The session store in production. Package F2 replaces this body with the store in the pod's
//! namespace (and adds its files under `sessions/production/`). Until then sessions live in
//! memory and end with the process.

pub mod pod_client;
pub mod record;
pub mod secrets;
pub mod tracker;

use std::sync::Arc;

use super::memory::MemorySessionStore;
use super::SessionStore;
use crate::production::{ProductionEnv, StartError};
use crate::readiness::GATE_SESSIONS;

pub async fn session_store(env: &ProductionEnv) -> Result<Arc<dyn SessionStore>, StartError> {
    env.readiness.gate(GATE_SESSIONS).set_ready();
    Ok(Arc::new(MemorySessionStore::new()))
}
