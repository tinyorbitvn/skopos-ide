//! What `/readyz` waits for besides the provider (decision 9 of the F0 brief): one gate per
//! store that must be in sync before the server takes requests. A memory store opens its gate
//! at once; package F1's registry and package F2's stores open theirs after their first read.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

pub const GATE_REGISTRY: &str = "registry";
pub const GATE_SESSIONS: &str = "sessions";
pub const GATE_SETTINGS: &str = "settings";

type Gates = Arc<Mutex<BTreeMap<&'static str, bool>>>;

fn lock(gates: &Gates) -> MutexGuard<'_, BTreeMap<&'static str, bool>> {
    gates.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Every gate; ready when each one is.
#[derive(Clone, Default)]
pub struct Readiness {
    gates: Gates,
}

impl Readiness {
    pub fn new() -> Self {
        Self::default()
    }

    /// The gate `name`, pending until its store calls [`ReadyGate::set_ready`]. Asking again
    /// for a name returns that gate in its current state.
    pub fn gate(&self, name: &'static str) -> ReadyGate {
        lock(&self.gates).entry(name).or_insert(false);
        ReadyGate {
            gates: Arc::clone(&self.gates),
            name,
        }
    }

    pub fn all_ready(&self) -> bool {
        lock(&self.gates).values().all(|ready| *ready)
    }

    /// The pending gates, in name order.
    pub fn pending(&self) -> Vec<&'static str> {
        lock(&self.gates)
            .iter()
            .filter(|(_, ready)| !**ready)
            .map(|(name, _)| *name)
            .collect()
    }
}

/// One store's gate.
#[derive(Clone)]
pub struct ReadyGate {
    gates: Gates,
    name: &'static str,
}

impl ReadyGate {
    pub fn set_ready(&self) {
        lock(&self.gates).insert(self.name, true);
    }

    /// The store lost its sync; `/readyz` answers 503 until it is back.
    pub fn set_pending(&self) {
        lock(&self.gates).insert(self.name, false);
    }

    pub fn name(&self) -> &'static str {
        self.name
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_gate_must_be_ready() {
        let readiness = Readiness::new();
        assert!(readiness.all_ready(), "no gate: ready");
        let registry = readiness.gate(GATE_REGISTRY);
        let sessions = readiness.gate(GATE_SESSIONS);
        assert_eq!(readiness.pending(), ["registry", "sessions"]);
        registry.set_ready();
        assert!(!readiness.all_ready());
        sessions.set_ready();
        assert!(readiness.all_ready());
        sessions.set_pending();
        assert_eq!(readiness.pending(), ["sessions"]);
        assert_eq!(sessions.name(), "sessions");
        let again = readiness.gate(GATE_SESSIONS);
        assert_eq!(
            readiness.pending(),
            ["sessions"],
            "asking again keeps the state"
        );
        again.set_ready();
        assert!(readiness.all_ready());
    }
}
