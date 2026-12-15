//! Where an entry's connection comes from (spec 5.11): its server, its CA and one token
//! provider. F0 makes `serviceAccountToken` (the entry's token) and `inCluster` (the pod's
//! token file); the cloud kinds are refused until package F1 wires them.

pub mod cache;
pub mod file_token;
pub mod in_cluster;
pub mod production;

use std::sync::Arc;

use futures::future::BoxFuture;
use skopos_core::auth_providers::{StaticToken, TokenProvider};

use crate::registry::{CredentialSpec, RegistryEntry};
use file_token::FileToken;
use in_cluster::InClusterEnv;

pub const NOT_IN_A_POD_MESSAGE: &str = "this server does not run in a pod";

/// What a person's `SourceCluster` is built from. The same `Arc` for the same entry keeps
/// every person's connection (`SourceCluster::same_connection`).
pub struct ClusterConnection {
    pub server: String,
    pub ca_pem: Option<Vec<u8>>,
    pub token: Arc<dyn TokenProvider>,
}

/// Why an entry has no connection. Never holds a token or a file's content.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CredentialError {
    /// A kind this build cannot use (decision 6 of the F0 brief).
    #[error("This server cannot use {0} credentials yet")]
    Unsupported(&'static str),
    #[error("{0}")]
    Unavailable(String),
}

/// Makes an entry's connection. Package F1 adds the cloud kinds behind this trait.
pub trait CredentialSource: Send + Sync + 'static {
    fn connection<'a>(
        &'a self,
        entry: &'a RegistryEntry,
    ) -> BoxFuture<'a, Result<ClusterConnection, CredentialError>>;

    /// Called for every entry on every `ProviderCache::connections` call, also when the cached
    /// connection is kept, before the cache's lock is taken. It must not block or do I/O. It
    /// passes on what is not a connection input: package F1 hands a renewed token to the
    /// entry's live token provider here, so a renewal changes no `Arc` and drops no stream.
    fn seen(&self, _entry: &RegistryEntry) {}

    /// A connection to this entry's cluster failed as unreachable: drop what was looked up for
    /// it (an address, a CA), so the next `connection` looks it up again. Package F1's source
    /// forwards it to `EndpointLookup::forget`.
    fn forget(&self, _entry: &RegistryEntry) {}
}

/// `serviceAccountToken` and `inCluster`.
pub struct BuiltinCredentials {
    in_cluster: Option<InClusterEnv>,
}

impl BuiltinCredentials {
    /// `in_cluster` is the pod's API server and files; `None` outside a pod.
    pub fn new(in_cluster: Option<InClusterEnv>) -> Self {
        Self { in_cluster }
    }

    pub async fn connect(
        &self,
        entry: &RegistryEntry,
    ) -> Result<ClusterConnection, CredentialError> {
        match &entry.credential {
            CredentialSpec::ServiceAccountToken => {
                let (Some(server), Some(token)) = (&entry.server, &entry.token) else {
                    return Err(CredentialError::Unavailable(format!(
                        "the registry entry {:?} has no server or token",
                        entry.name
                    )));
                };
                Ok(ClusterConnection {
                    server: server.clone(),
                    ca_pem: entry.ca_pem.clone(),
                    token: Arc::new(StaticToken::new(token.expose())),
                })
            }
            CredentialSpec::InCluster => {
                let Some(pod) = &self.in_cluster else {
                    return Err(CredentialError::Unavailable(
                        NOT_IN_A_POD_MESSAGE.to_string(),
                    ));
                };
                let ca = tokio::fs::read(&pod.ca_path).await.map_err(|error| {
                    CredentialError::Unavailable(format!(
                        "cannot read the pod's CA: {}",
                        error.kind()
                    ))
                })?;
                Ok(ClusterConnection {
                    server: pod.server.clone(),
                    ca_pem: Some(ca),
                    token: Arc::new(FileToken::new(pod.token_path.clone())),
                })
            }
            CredentialSpec::Aws { .. } => Err(CredentialError::Unsupported("aws")),
            CredentialSpec::Azure { .. } => Err(CredentialError::Unsupported("azure")),
            CredentialSpec::Gcp { .. } => Err(CredentialError::Unsupported("gcp")),
        }
    }
}

impl CredentialSource for BuiltinCredentials {
    fn connection<'a>(
        &'a self,
        entry: &'a RegistryEntry,
    ) -> BoxFuture<'a, Result<ClusterConnection, CredentialError>> {
        Box::pin(self.connect(entry))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry::{FeatureOverrides, RegistryEntry};
    use crate::secret::SecretString;

    fn entry(credential: CredentialSpec) -> RegistryEntry {
        RegistryEntry {
            name: "prod".to_string(),
            display_name: "Production".to_string(),
            server: Some("https://10.0.0.1:6443".to_string()),
            proxy_url: None,
            credential,
            groups: Vec::new(),
            features: FeatureOverrides::default(),
            ca_pem: Some(b"ca".to_vec()),
            token: Some(SecretString::new("sa-token")),
            renewed_token: None,
        }
    }

    #[tokio::test]
    async fn a_service_account_entry_connects_with_its_own_token() {
        let credentials = BuiltinCredentials::new(None);
        let connection = credentials
            .connect(&entry(CredentialSpec::ServiceAccountToken))
            .await
            .expect("a connection");
        assert_eq!(connection.server, "https://10.0.0.1:6443");
        assert_eq!(connection.ca_pem.as_deref(), Some(&b"ca"[..]));
        let token = connection.token.token().await.expect("a token");
        assert_eq!(token.bearer.expose(), "sa-token");
        assert_eq!(token.expires_at, None);
    }

    #[tokio::test]
    async fn the_cloud_kinds_are_refused_for_now() {
        let credentials = BuiltinCredentials::new(None);
        let aws = CredentialSpec::Aws {
            region: "eu-west-1".to_string(),
            cluster_name: "prod".to_string(),
            role_arn: None,
        };
        let error = credentials.connect(&entry(aws)).await.err();
        assert_eq!(error, Some(CredentialError::Unsupported("aws")));
        assert_eq!(
            CredentialError::Unsupported("gcp").to_string(),
            "This server cannot use gcp credentials yet"
        );
    }

    #[tokio::test]
    async fn in_cluster_needs_the_pod_and_reads_its_files() {
        let outside = BuiltinCredentials::new(None);
        assert_eq!(
            outside
                .connect(&entry(CredentialSpec::InCluster))
                .await
                .err(),
            Some(CredentialError::Unavailable(
                NOT_IN_A_POD_MESSAGE.to_string()
            ))
        );
        let dir = tempfile::tempdir().expect("temp dir");
        std::fs::write(dir.path().join("ca.crt"), "pod ca").expect("ca");
        std::fs::write(dir.path().join("token"), "first-token\n").expect("token");
        let pod = BuiltinCredentials::new(Some(InClusterEnv {
            server: "https://10.96.0.1:443".to_string(),
            ca_path: dir.path().join("ca.crt"),
            token_path: dir.path().join("token"),
        }));
        let connection = pod
            .connect(&entry(CredentialSpec::InCluster))
            .await
            .expect("a connection");
        assert_eq!(connection.server, "https://10.96.0.1:443");
        assert_eq!(connection.ca_pem.as_deref(), Some(&b"pod ca"[..]));
        let first = connection.token.token().await.expect("a token");
        assert_eq!(first.bearer.expose(), "first-token");
        std::fs::write(dir.path().join("token"), "rotated-token").expect("token");
        let second = connection.token.token().await.expect("a token");
        assert_eq!(second.bearer.expose(), "rotated-token");
    }
}
