//! The credential jobs of a pod (spec 5.9 "Per-cluster jobs" and 5.11; decisions 4 to 8 of
//! the F1 brief): the status check of every cluster and, from Task 9, the token renewal.

use std::future::Future;
use std::panic::AssertUnwindSafe;
use std::sync::Arc;
use std::time::Duration;

use chrono::DateTime;
use futures::future::join_all;
use futures::FutureExt as _;
use k8s_openapi::api::core::v1::Secret;
use kube::api::{Api, Patch, PatchParams};
use skopos_core::error::{ErrorCode, IpcError};

use super::cell::token_claims;
use super::owner::does_cluster_jobs;
use super::source::KubeCredentials;
use super::status::{EntryState, EntryStatus};
use super::target::{bounded, review, TargetAddress, TargetError};
use crate::clock::rfc3339;
use crate::credentials::ClusterConnection;
use crate::production::LateParts;
use crate::registry::production::secret_store::secret_name;
use crate::registry::{CredentialSpec, RegistryEntry};

/// One cluster's job, cut after this long. The longest is a renewal whose TokenRequest gets a
/// 401: that TokenRequest, the review, the review with `token`, a TokenRequest from `token`,
/// the `renewed-token` PATCH, then the status GET and PATCH, each up to `target::CALL_LIMIT`
/// (the renewal is stored about 50 s in). A cloud status job is the token's prefetch, the
/// review, the GET, the PATCH and a recheck's lookup (two calls for AWS). The first asks of a
/// pass wait in `connections`, outside this bound: at most about 20 s for a cloud lookup.
pub const CLUSTER_LIMIT: Duration = Duration::from_secs(60);
/// The shortest lifetime the API server gives a TokenRequest: ten minutes.
pub const LIFETIME_MIN_SECONDS: i64 = 600;
/// The longest: 2^32 seconds. A longer ask gets a 422, and no renewal would ever work.
pub const LIFETIME_MAX_SECONDS: i64 = 1 << 32;
pub const NO_CONNECTION_MESSAGE: &str = "this registry entry has no connection yet";

pub struct CredentialJobs {
    source: Arc<KubeCredentials>,
    /// The Secrets of the pod's namespace, through the pod's own client.
    secrets: Api<Secret>,
    lifetime_seconds: i64,
    replica: Option<String>,
}

fn lifetime_of(hours: u32) -> i64 {
    (i64::from(hours) * 3600).clamp(LIFETIME_MIN_SECONDS, LIFETIME_MAX_SECONDS)
}

/// `job`, or a warning once it ran for `CLUSTER_LIMIT`. A panic in it is caught and logged
/// without its text: one late job runs every cluster's job, so a panic must not stop the
/// renewals of the others.
async fn bounded_job(name: &str, job: impl Future<Output = ()>) {
    let job = AssertUnwindSafe(tokio::time::timeout(CLUSTER_LIMIT, job));
    match job.catch_unwind().await {
        Ok(Ok(())) => {}
        Ok(Err(_)) => {
            tracing::warn!("the credential job of cluster \"{name}\" took longer than 60 seconds")
        }
        Err(_) => tracing::error!("the credential job of cluster \"{name}\" panicked"),
    }
}

impl CredentialJobs {
    /// `lifetime_hours` is `credentials.tokenLifetimeHours`; under ten minutes counts as ten,
    /// over 2^32 seconds as 2^32.
    pub fn new(
        source: Arc<KubeCredentials>,
        secrets: Api<Secret>,
        lifetime_hours: u32,
        replica: Option<String>,
    ) -> CredentialJobs {
        CredentialJobs {
            source,
            secrets,
            lifetime_seconds: lifetime_of(lifetime_hours),
            replica,
        }
    }

    /// The lifetime a renewal asks TokenRequest for, in seconds.
    pub fn lifetime_seconds(&self) -> i64 {
        self.lifetime_seconds
    }

    /// The clusters whose jobs this replica does, each with its connection if it has one.
    async fn clusters(
        &self,
        parts: &LateParts,
    ) -> Vec<(RegistryEntry, Option<Arc<ClusterConnection>>)> {
        let entries = parts.users.registry().entries();
        self.source.retain(&entries);
        let connections = parts.users.providers().connections(&entries).await;
        entries
            .iter()
            .filter(|entry| does_cluster_jobs(self.replica.as_deref(), &entry.name))
            .map(|entry| (entry.clone(), connections.get(&entry.name).cloned()))
            .collect()
    }

    /// One status check of every cluster, all at once.
    pub async fn check_all(&self, parts: &LateParts) {
        let clusters = self.clusters(parts).await;
        let mut checks = Vec::with_capacity(clusters.len());
        for (entry, connection) in &clusters {
            checks.push(bounded_job(
                &entry.name,
                self.check_status(parts, entry, connection.as_deref()),
            ));
        }
        join_all(checks).await;
    }

    async fn check_status(
        &self,
        parts: &LateParts,
        entry: &RegistryEntry,
        connection: Option<&ClusterConnection>,
    ) {
        let status = self.probe(entry, connection).await;
        self.write_status(entry, &status, parts).await;
        if status.state == EntryState::Unreachable {
            parts.users.recheck_cluster(&entry.name).await;
        }
    }

    async fn probe(
        &self,
        entry: &RegistryEntry,
        connection: Option<&ClusterConnection>,
    ) -> EntryStatus {
        let Some(connection) = connection else {
            let message = self
                .source
                .last_error(&entry.name)
                .unwrap_or_else(|| NO_CONNECTION_MESSAGE.to_string());
            return EntryStatus::new(EntryState::Failed, &message, None);
        };
        let expires = self.token_expires(entry);
        let address = TargetAddress::of(connection, entry);
        match review(address, Arc::clone(&connection.token)).await {
            Ok(()) => EntryStatus::new(EntryState::Ready, "", expires),
            Err(TargetError::Api(error)) => match error.code {
                ErrorCode::Unauthorized => {
                    EntryStatus::new(EntryState::Unauthorized, &error.message, expires)
                }
                ErrorCode::Unreachable => {
                    EntryStatus::new(EntryState::Unreachable, &error.message, expires)
                }
                _ => EntryStatus::new(EntryState::Failed, &error.message, expires),
            },
            Err(error) => EntryStatus::new(EntryState::Failed, error.message(), expires),
        }
    }

    /// The RFC 3339 end of a `serviceAccountToken` cluster's token in use, if it has one.
    fn token_expires(&self, entry: &RegistryEntry) -> Option<String> {
        if entry.credential != CredentialSpec::ServiceAccountToken {
            return None;
        }
        let in_use = self.source.cell(&entry.name)?.in_use()?;
        let claims = token_claims(in_use.token.expose())?;
        DateTime::from_timestamp(claims.expires_at, 0).map(rfc3339)
    }

    /// Writes `status` to the entry's Secret when it differs from what the Secret holds.
    async fn write_status(&self, entry: &RegistryEntry, status: &EntryStatus, parts: &LateParts) {
        let name = secret_name(&entry.name);
        let read = bounded(async { self.secrets.get(&name).await.map_err(IpcError::from) }).await;
        let secret = match read {
            Ok(secret) => secret,
            Err(error) => {
                if error.code != ErrorCode::NotFound {
                    tracing::warn!(
                        "cannot read the Secret of cluster \"{}\": {}",
                        entry.name,
                        error.message
                    );
                }
                return;
            }
        };
        if status.same_as(secret.metadata.annotations.as_ref()) {
            return;
        }
        let patch = status.patch(parts.clock.now());
        let written = bounded(async {
            self.secrets
                .patch(&name, &PatchParams::default(), &Patch::Merge(&patch))
                .await
                .map(|_| ())
                .map_err(IpcError::from)
        })
        .await;
        if let Err(error) = written {
            if error.code != ErrorCode::NotFound {
                tracing::warn!(
                    "cannot write the status of cluster \"{}\": {}",
                    entry.name,
                    error.message
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_lifetime_is_the_configured_hours_and_never_under_ten_minutes() {
        assert_eq!(lifetime_of(24), 86_400);
        assert_eq!(lifetime_of(1), 3_600);
        assert_eq!(lifetime_of(0), LIFETIME_MIN_SECONDS);
        assert_eq!(lifetime_of(u32::MAX), LIFETIME_MAX_SECONDS);
    }

    #[tokio::test]
    async fn a_job_that_panics_is_caught_and_the_next_one_runs() {
        bounded_job("alpha", async { panic!("a test panic") }).await;
        let mut ran = false;
        bounded_job("beta", async { ran = true }).await;
        assert!(ran, "the pass goes on after a panic");
    }
}
