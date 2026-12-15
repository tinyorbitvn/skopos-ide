//! The credential source in a pod (spec 5.11; decisions 7 and 9 of the F1 brief): one token
//! cell per `serviceAccountToken` cluster, one provider and endpoint lookup per cloud entry
//! content, and `BuiltinCredentials` for `inCluster`.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use futures::future::BoxFuture;
use skopos_core::auth_providers::{CloudEnv, TokenProvider};

use super::cell::{CellToken, TokenCell};
use super::cloud::{cloud_parts, CloudParts};
use crate::clock::Clock;
use crate::credentials::in_cluster::InClusterEnv;
use crate::credentials::{
    BuiltinCredentials, ClusterConnection, CredentialError, CredentialSource,
};
use crate::registry::{CredentialSpec, RegistryEntry};

enum Slot {
    Token {
        cell: Arc<TokenCell>,
        provider: Arc<dyn TokenProvider>,
    },
    Cloud {
        spec: CredentialSpec,
        parts: CloudParts,
    },
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

pub struct KubeCredentials {
    builtin: BuiltinCredentials,
    cloud: Arc<CloudEnv>,
    clock: Arc<dyn Clock>,
    slots: Mutex<BTreeMap<String, Slot>>,
    /// The last connection error of each entry, by name; safe to write and log.
    errors: Mutex<BTreeMap<String, String>>,
}

impl KubeCredentials {
    pub fn new(in_cluster: InClusterEnv, cloud: Arc<CloudEnv>, clock: Arc<dyn Clock>) -> Self {
        KubeCredentials {
            builtin: BuiltinCredentials::new(Some(in_cluster)),
            cloud,
            clock,
            slots: Mutex::new(BTreeMap::new()),
            errors: Mutex::new(BTreeMap::new()),
        }
    }

    /// The token cell of a `serviceAccountToken` cluster that has connected.
    pub fn cell(&self, name: &str) -> Option<Arc<TokenCell>> {
        match lock(&self.slots).get(name) {
            Some(Slot::Token { cell, .. }) => Some(Arc::clone(cell)),
            _ => None,
        }
    }

    pub fn last_error(&self, name: &str) -> Option<String> {
        lock(&self.errors).get(name).cloned()
    }

    /// Drops what the source keeps for clusters that are not in `entries`.
    pub fn retain(&self, entries: &[RegistryEntry]) {
        let known = |name: &String| entries.iter().any(|entry| &entry.name == name);
        lock(&self.slots).retain(|name, _| known(name));
        lock(&self.errors).retain(|name, _| known(name));
    }

    fn cell_provider(&self, entry: &RegistryEntry) -> Arc<dyn TokenProvider> {
        let mut slots = lock(&self.slots);
        if let Some(Slot::Token { cell, provider }) = slots.get(&entry.name) {
            cell.seen(entry);
            return Arc::clone(provider);
        }
        let cell = TokenCell::new(entry, Arc::clone(&self.clock));
        let provider: Arc<dyn TokenProvider> = Arc::new(CellToken(Arc::clone(&cell)));
        slots.insert(
            entry.name.clone(),
            Slot::Token {
                cell,
                provider: Arc::clone(&provider),
            },
        );
        provider
    }

    fn cloud_slot(&self, entry: &RegistryEntry) -> Result<CloudParts, CredentialError> {
        let mut slots = lock(&self.slots);
        if let Some(Slot::Cloud { spec, parts }) = slots.get(&entry.name) {
            if *spec == entry.credential {
                return Ok(parts.clone());
            }
        }
        let parts = match cloud_parts(&entry.credential, &self.cloud) {
            Some(Ok(parts)) => parts,
            Some(Err(error)) => return Err(CredentialError::Unavailable(error.message)),
            None => return Err(CredentialError::Unsupported(entry.credential.kind())),
        };
        slots.insert(
            entry.name.clone(),
            Slot::Cloud {
                spec: entry.credential.clone(),
                parts: parts.clone(),
            },
        );
        Ok(parts)
    }

    async fn connect(&self, entry: &RegistryEntry) -> Result<ClusterConnection, CredentialError> {
        match &entry.credential {
            CredentialSpec::ServiceAccountToken => {
                let (Some(server), Some(_)) = (&entry.server, &entry.token) else {
                    return Err(CredentialError::Unavailable(format!(
                        "the registry entry {:?} has no server or token",
                        entry.name
                    )));
                };
                Ok(ClusterConnection {
                    server: server.clone(),
                    ca_pem: entry.ca_pem.clone(),
                    token: self.cell_provider(entry),
                })
            }
            CredentialSpec::InCluster => self.builtin.connect(entry).await,
            CredentialSpec::Aws { .. }
            | CredentialSpec::Azure { .. }
            | CredentialSpec::Gcp { .. } => {
                let parts = self.cloud_slot(entry)?;
                let endpoint = parts
                    .lookup
                    .endpoint()
                    .await
                    .map_err(|error| CredentialError::Unavailable(error.message))?;
                Ok(ClusterConnection {
                    server: endpoint.server,
                    ca_pem: Some(endpoint.ca_pem),
                    token: parts.provider,
                })
            }
        }
    }

    fn note(&self, entry: &RegistryEntry, outcome: &Result<ClusterConnection, CredentialError>) {
        let mut errors = lock(&self.errors);
        match outcome {
            Ok(_) => {
                errors.remove(&entry.name);
            }
            Err(error) => {
                errors.insert(entry.name.clone(), error.to_string());
            }
        }
    }
}

impl CredentialSource for KubeCredentials {
    fn connection<'a>(
        &'a self,
        entry: &'a RegistryEntry,
    ) -> BoxFuture<'a, Result<ClusterConnection, CredentialError>> {
        Box::pin(async move {
            let outcome = self.connect(entry).await;
            self.note(entry, &outcome);
            outcome
        })
    }

    fn seen(&self, entry: &RegistryEntry) {
        if entry.credential != CredentialSpec::ServiceAccountToken {
            return;
        }
        if let Some(Slot::Token { cell, .. }) = lock(&self.slots).get(&entry.name) {
            cell.seen(entry);
        }
    }

    fn forget(&self, entry: &RegistryEntry) {
        if let Some(Slot::Cloud { parts, .. }) = lock(&self.slots).get(&entry.name) {
            parts.lookup.forget();
        }
    }
}
