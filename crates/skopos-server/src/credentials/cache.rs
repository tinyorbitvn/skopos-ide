//! One connection per registry entry for the life of the process (program map section 7):
//! a new one only when the inputs it was made from change, so an unchanged entry keeps every
//! person's connection. A connection that could not be made is asked for again after
//! [`RETRY_AFTER_SECONDS`].

use std::collections::BTreeMap;
use std::sync::Arc;

use chrono::{DateTime, TimeDelta, Utc};

use super::{ClusterConnection, CredentialError, CredentialSource};
use crate::clock::Clock;
use crate::registry::{CredentialSpec, EntryRefusal, RegistryEntry};
use crate::secret::SecretString;

/// How long an unavailable connection stays cached before it is asked for again.
pub const RETRY_AFTER_SECONDS: i64 = 30;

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
    /// A failure is kept too, so it is not asked for at every list change.
    outcome: Result<Arc<ClusterConnection>, CredentialError>,
    asked_at: DateTime<Utc>,
}

impl Cached {
    /// Whether the connection is to be asked for again. An unsupported kind stays one.
    fn is_due(&self, now: DateTime<Utc>) -> bool {
        matches!(self.outcome, Err(CredentialError::Unavailable(_)))
            && now.signed_duration_since(self.asked_at) >= TimeDelta::seconds(RETRY_AFTER_SECONDS)
    }
}

pub struct ProviderCache {
    source: Arc<dyn CredentialSource>,
    clock: Arc<dyn Clock>,
    cached: tokio::sync::Mutex<BTreeMap<String, Cached>>,
}

impl ProviderCache {
    pub fn new(source: Arc<dyn CredentialSource>, clock: Arc<dyn Clock>) -> Self {
        Self {
            source,
            clock,
            cached: tokio::sync::Mutex::new(BTreeMap::new()),
        }
    }

    /// The connection of every entry that has one, by entry name. Forgets the entries that are
    /// gone; logs an entry whose connection fails, once per change of its inputs or error.
    pub async fn connections(
        &self,
        entries: &[RegistryEntry],
    ) -> BTreeMap<String, Arc<ClusterConnection>> {
        let mut cached = self.cached.lock().await;
        cached.retain(|name, _| entries.iter().any(|entry| &entry.name == name));
        let mut connections = BTreeMap::new();
        for entry in entries {
            let inputs = ConnectionInputs::of(entry);
            let now = self.clock.now();
            let known = cached
                .get(&entry.name)
                .filter(|known| known.inputs == inputs);
            if known.is_none_or(|known| known.is_due(now)) {
                let before = known.and_then(|known| known.outcome.as_ref().err().cloned());
                let outcome = self.source.connection(entry).await.map(Arc::new);
                if let Err(error) = &outcome {
                    if before.as_ref() != Some(error) {
                        let refusal = EntryRefusal {
                            name: entry.name.clone(),
                            reason: error.to_string(),
                        };
                        tracing::warn!("{refusal}");
                    }
                }
                let made = Cached {
                    inputs,
                    outcome,
                    asked_at: now,
                };
                cached.insert(entry.name.clone(), made);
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

    /// Forgets the connection of `name`, for one that stopped working (spec 5.11): the next
    /// list asks for it again.
    pub async fn invalidate(&self, name: &str) {
        self.cached.lock().await.remove(name);
    }

    /// Whether a failed connection is to be asked for again. `false` while one is being made.
    pub fn retry_due(&self) -> bool {
        let now = self.clock.now();
        self.cached
            .try_lock()
            .is_ok_and(|cached| cached.values().any(|known| known.is_due(now)))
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
    use crate::clock::ManualClock;
    use crate::credentials::CredentialError;
    use crate::registry::{CredentialSpec, FeatureOverrides};
    use crate::secret::SecretString;

    #[derive(Default)]
    struct Counting {
        calls: AtomicUsize,
        /// How many of the next calls find the connection unavailable.
        failures: AtomicUsize,
    }

    fn clock() -> Arc<ManualClock> {
        Arc::new(ManualClock::new(DateTime::UNIX_EPOCH))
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
                let left = self.failures.load(Ordering::SeqCst);
                if left > 0 {
                    self.failures.store(left - 1, Ordering::SeqCst);
                    return Err(CredentialError::Unavailable("throttled".to_string()));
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
        let cache = ProviderCache::new(source.clone(), clock());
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
        let cache = ProviderCache::new(source.clone(), clock());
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

    #[tokio::test]
    async fn an_unavailable_connection_is_asked_for_again_and_an_unsupported_one_is_not() {
        let source = Arc::new(Counting::default());
        source.failures.store(1, Ordering::SeqCst);
        let clock = clock();
        let cache = ProviderCache::new(source.clone(), clock.clone());
        let mut cloud = entry("cloud", "Cloud", "t");
        cloud.credential = CredentialSpec::Aws {
            region: "eu-west-1".to_string(),
            cluster_name: "prod".to_string(),
            role_arn: None,
        };
        let entries = [entry("prod", "Production", "t1"), cloud];
        assert!(cache.connections(&entries).await.is_empty());
        assert!(!cache.retry_due());

        clock.advance(TimeDelta::seconds(RETRY_AFTER_SECONDS - 1));
        assert!(cache.connections(&entries).await.is_empty());
        assert_eq!(source.calls.load(Ordering::SeqCst), 2);

        clock.advance(TimeDelta::seconds(1));
        assert!(cache.retry_due());
        assert_eq!(cache.connections(&entries).await.len(), 1);
        assert_eq!(source.calls.load(Ordering::SeqCst), 3, "only prod again");
        assert!(!cache.retry_due());
    }

    #[tokio::test]
    async fn an_invalidated_connection_is_made_again() {
        let source = Arc::new(Counting::default());
        let cache = ProviderCache::new(source.clone(), clock());
        let entries = [entry("prod", "Production", "t1")];
        let first = cache.connections(&entries).await;
        cache.invalidate("prod").await;
        assert!(cache.cached("prod").await.is_none());
        let second = cache.connections(&entries).await;
        assert!(!Arc::ptr_eq(&first["prod"].token, &second["prod"].token));
        assert_eq!(source.calls.load(Ordering::SeqCst), 2);
    }
}
