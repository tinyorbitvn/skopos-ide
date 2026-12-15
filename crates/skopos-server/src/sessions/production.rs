//! The session store in production: one Secret per session in the pod's namespace
//! (`production/secrets.rs`), or memory outside a pod, where sessions end with the process.
//! `production/pod_client.rs` builds the client for the pod's own API server; the settings
//! store uses it too.

pub mod pod_client;
pub mod record;
pub mod secrets;
pub mod tracker;

use std::sync::Arc;

use self::pod_client::{build_pod_client, pod_target, StoreTimings};
use self::secrets::SecretSessionStore;
use super::memory::MemorySessionStore;
use super::SessionStore;
use crate::production::{ProductionEnv, StartError};
use crate::readiness::GATE_SESSIONS;

/// The part's name in a [`StartError`] and in the line that says the sessions stay in memory.
pub const SESSIONS_PART: &str = "sessions";

/// In a pod (its namespace and its API server both known): the Secret store, its watch on the
/// production parts' tasks, and the `sessions` gate pending until the watch's first list.
/// Elsewhere: the memory store, and the gate ready at once.
pub async fn session_store(env: &ProductionEnv) -> Result<Arc<dyn SessionStore>, StartError> {
    let gate = env.readiness.gate(GATE_SESSIONS);
    let Some((namespace, in_cluster)) = pod_target(env, SESSIONS_PART) else {
        gate.set_ready();
        return Ok(Arc::new(MemorySessionStore::new()));
    };
    let client =
        build_pod_client(in_cluster).map_err(|message| StartError::new(SESSIONS_PART, message))?;
    let store = SecretSessionStore::new(client, namespace, StoreTimings::production());
    env.background.spawn(store.watch(gate));
    Ok(Arc::new(store))
}
