//! One connection per registry entry for the life of the process (program map section 7):
//! a new one only when the inputs it was made from change, so an unchanged entry keeps every
//! person's connection.

use std::collections::BTreeMap;
use std::sync::Arc;

use super::{ClusterConnection, CredentialError, CredentialSource};
use crate::registry::{CredentialSpec, EntryRefusal, RegistryEntry};
use crate::secret::SecretString;

/// What a connection is made from. The display name, groups, features and proxy are not: they
/// are read at each list change and need no new provider.
#[derive(PartialEq, Eq)]
struct ConnectionInputs {
    server: Option<String>,
    ca_pem: Option<Vec<u8>>,
    credential: CredentialSpec,
    token: Option<SecretString>,
}

impl ConnectionInputs {
    fn of(entry: &RegistryEntry) -> ConnectionInputs {
        ConnectionInputs {
            server: entry.server.clone(),
            ca_pem: entry.ca_pem.clone(),
            credential: entry.credential.clone(),
            token: entry.token.clone(),
        }
    }
}

struct Cached {
    inputs: ConnectionInputs,
    /// A failure is kept too, so it is asked for and logged once per change of the inputs.
    outcome: Result<Arc<ClusterConnection>, CredentialError>,
}

pub struct ProviderCache {
    source: Arc<dyn CredentialSource>,
    cached: tokio::sync::Mutex<BTreeMap<String, Cached>>,
}

impl ProviderCache {
    pub fn new(source: Arc<dyn CredentialSource>) -> Self {
        Self {
            source,
            cached: tokio::sync::Mutex::new(BTreeMap::new()),
        }
    }

    /// The connection of every entry that has one, by entry name. Forgets the entries that are
    /// gone; logs an entry whose connection fails, once per change of its inputs.
    pub async fn connections(
        &self,
        entries: &[RegistryEntry],
    ) -> BTreeMap<String, Arc<ClusterConnection>> {
        let mut cached = self.cached.lock().await;
        cached.retain(|name, _| entries.iter().any(|entry| &entry.name == name));
        let mut connections = BTreeMap::new();
        for entry in entries {
            let inputs = ConnectionInputs::of(entry);
            let fresh = cached
                .get(&entry.name)
                .is_some_and(|known| known.inputs == inputs);
            if !fresh {
                let outcome = self.source.connection(entry).await.map(Arc::new);
                if let Err(error) = &outcome {
                    let refusal = EntryRefusal {
                        name: entry.name.clone(),
                        reason: error.to_string(),
                    };
                    tracing::warn!("{refusal}");
                }
                cached.insert(entry.name.clone(), Cached { inputs, outcome });
            }
            if let Some(Cached {
                outcome: Ok(connection),
                ..
            }) = cached.get(&entry.name)
            {
                connections.insert(entry.name.clone(), Arc::clone(connection));
            }
        }
        connections
    }

    /// The connection last made for `name`, if it worked.
    pub async fn cached(&self, name: &str) -> Option<Arc<ClusterConnection>> {
        match self.cached.lock().await.get(name) {
            Some(Cached {
                outcome: Ok(connection),
                ..
            }) => Some(Arc::clone(connection)),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use futures::future::BoxFuture;
    use skopos_core::auth_providers::StaticToken;

    use super::*;
    use crate::credentials::CredentialError;
    use crate::registry::{CredentialSpec, FeatureOverrides};
    use crate::secret::SecretString;

    #[derive(Default)]
    struct Counting {
        calls: AtomicUsize,
    }

    impl CredentialSource for Counting {
        fn connection<'a>(
            &'a self,
            entry: &'a RegistryEntry,
        ) -> BoxFuture<'a, Result<ClusterConnection, CredentialError>> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move {
                if entry.credential.kind() == "aws" {
                    return Err(CredentialError::Unsupported("aws"));
                }
                Ok(ClusterConnection {
                    server: entry.server.clone().unwrap_or_default(),
                    ca_pem: entry.ca_pem.clone(),
                    token: Arc::new(StaticToken::new("token")),
                })
            })
        }
    }

    fn entry(name: &str, display_name: &str, token: &str) -> RegistryEntry {
        RegistryEntry {
            name: name.to_string(),
            display_name: display_name.to_string(),
            server: Some("https://10.0.0.1:6443".to_string()),
            proxy_url: None,
            credential: CredentialSpec::ServiceAccountToken,
            groups: Vec::new(),
            features: FeatureOverrides::default(),
            ca_pem: Some(b"ca".to_vec()),
            token: Some(SecretString::new(token)),
            renewed_token: None,
        }
    }

    #[tokio::test]
    async fn the_same_inputs_keep_the_same_provider() {
        let source = Arc::new(Counting::default());
        let cache = ProviderCache::new(source.clone());
        let first = cache
            .connections(&[entry("prod", "Production", "t1")])
            .await;
        let renamed = cache
            .connections(&[entry("prod", "Production EU", "t1")])
            .await;
        assert!(Arc::ptr_eq(&first["prod"].token, &renamed["prod"].token));
        assert_eq!(source.calls.load(Ordering::SeqCst), 1);
        let rotated = cache
            .connections(&[entry("prod", "Production EU", "t2")])
            .await;
        assert!(!Arc::ptr_eq(&first["prod"].token, &rotated["prod"].token));
        assert_eq!(source.calls.load(Ordering::SeqCst), 2);
        let cached = cache.cached("prod").await.expect("cached");
        assert!(Arc::ptr_eq(&cached.token, &rotated["prod"].token));
    }

    #[tokio::test]
    async fn a_removed_entry_leaves_the_cache_and_a_failure_is_asked_once() {
        let source = Arc::new(Counting::default());
        let cache = ProviderCache::new(source.clone());
        let mut cloud = entry("cloud", "Cloud", "t");
        cloud.credential = CredentialSpec::Aws {
            region: "eu-west-1".to_string(),
            cluster_name: "prod".to_string(),
            role_arn: None,
        };
        cloud.server = None;
        cloud.ca_pem = None;
        cloud.token = None;
        let both = cache
            .connections(&[entry("prod", "Production", "t1"), cloud.clone()])
            .await;
        assert_eq!(both.keys().cloned().collect::<Vec<_>>(), ["prod"]);
        let again = cache
            .connections(&[entry("prod", "Production", "t1"), cloud])
            .await;
        assert_eq!(again.len(), 1);
        assert_eq!(source.calls.load(Ordering::SeqCst), 2);
        let none = cache.connections(&[]).await;
        assert!(none.is_empty());
        assert!(cache.cached("prod").await.is_none());
    }
}
