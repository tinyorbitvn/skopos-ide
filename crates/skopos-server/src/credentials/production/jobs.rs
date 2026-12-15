//! The credential jobs of a pod (spec 5.9 "Per-cluster jobs" and 5.11; decisions 4 to 8 of
//! the F1 brief): the status check of every cluster and, from Task 9, the token renewal.

use std::collections::HashMap;
use std::future::Future;
use std::panic::AssertUnwindSafe;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use chrono::{DateTime, Utc};
use futures::future::join_all;
use futures::FutureExt as _;
use k8s_openapi::api::core::v1::Secret;
use kube::api::{Api, Patch, PatchParams};
use skopos_core::auth_providers::{StaticToken, TokenProvider};
use skopos_core::error::{ErrorCode, IpcError};

use super::cell::{token_claims, ServiceAccountName, TokenCell, TokenInUse, TokenSource};
use super::owner::does_cluster_jobs;
use super::source::KubeCredentials;
use super::status::{EntryState, EntryStatus, RenewedTokenPatch};
use super::target::{bounded, request_token, review, TargetAddress, TargetError};
use crate::clock::rfc3339;
use crate::credentials::ClusterConnection;
use crate::production::LateParts;
use crate::registry::production::secret_store::secret_name;
use crate::registry::{CredentialSpec, RegistryEntry};
use crate::secret::SecretString;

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

/// Decision 3 of the F1 brief: renewal is looked at once a minute, by the server's clock.
pub const RENEWAL_EVERY_SECONDS: i64 = 60;
/// Spec 5.11: every cluster's status every five minutes.
pub const STATUS_EVERY_SECONDS: i64 = 300;
/// How often the loop reads the server's clock: a pass starts at most a second late, and an
/// idle loop costs one clock read a second.
pub const JOB_TICK: Duration = Duration::from_secs(1);

/// True when nothing ran yet, when `every_seconds` passed since `last`, or when the clock
/// went back.
pub fn due(last: Option<DateTime<Utc>>, now: DateTime<Utc>, every_seconds: i64) -> bool {
    match last {
        None => true,
        Some(last) => {
            let passed = now.signed_duration_since(last).num_seconds();
            passed >= every_seconds || passed < 0
        }
    }
}

/// What one renewal did.
enum Renewal {
    NotDue,
    Renewed,
    /// TokenRequest answered 401: the status check finds out which token still works.
    Refused,
    /// The call or the Secret's write failed (logged): still due, so the next pass asks again.
    Failed,
}

pub struct CredentialJobs {
    source: Arc<KubeCredentials>,
    /// The Secrets of the pod's namespace, through the pod's own client.
    secrets: Api<Secret>,
    lifetime_seconds: i64,
    replica: Option<String>,
    /// The renewal line logged last per cluster: a renewal that keeps failing is asked again
    /// every minute, and logged once per message.
    renewal_logs: Mutex<HashMap<String, String>>,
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
            renewal_logs: Mutex::new(HashMap::new()),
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

    /// One renewal look at every cluster, all at once.
    pub async fn renew_all(&self, parts: &LateParts) {
        let clusters = self.clusters(parts).await;
        self.renewal_logs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|name, _| clusters.iter().any(|(entry, _)| &entry.name == name));
        let now = parts.clock.now().timestamp();
        let mut renewals = Vec::with_capacity(clusters.len());
        for (entry, connection) in &clusters {
            renewals.push(bounded_job(
                &entry.name,
                self.renew_one(parts, entry, connection.as_deref(), now),
            ));
        }
        join_all(renewals).await;
    }

    async fn renew_one(
        &self,
        parts: &LateParts,
        entry: &RegistryEntry,
        connection: Option<&ClusterConnection>,
        now: i64,
    ) {
        let Some(connection) = connection else {
            return;
        };
        match self.renew_if_due(entry, connection, now).await {
            Renewal::Renewed | Renewal::Refused => {
                self.check_status(parts, entry, Some(connection)).await;
            }
            Renewal::NotDue | Renewal::Failed => {}
        }
    }

    async fn renew_if_due(
        &self,
        entry: &RegistryEntry,
        connection: &ClusterConnection,
        now: i64,
    ) -> Renewal {
        if entry.credential != CredentialSpec::ServiceAccountToken {
            return Renewal::NotDue;
        }
        let Some(cell) = self.source.cell(&entry.name) else {
            return Renewal::NotDue;
        };
        let Some(in_use) = cell.in_use() else {
            return Renewal::NotDue;
        };
        let Some(claims) = token_claims(in_use.token.expose()) else {
            return Renewal::NotDue;
        };
        let Some(account) = claims.account.as_ref() else {
            return Renewal::NotDue;
        };
        if now < claims.renew_at() {
            return Renewal::NotDue;
        }
        self.renew_with(entry, connection, &cell, account, &in_use.token)
            .await
    }

    /// A new token for `account` asked with `token`. Stored in the Secret first and used only
    /// once stored, and only while `token` is still the one in use (a compare-and-set).
    async fn renew_with(
        &self,
        entry: &RegistryEntry,
        connection: &ClusterConnection,
        cell: &TokenCell,
        account: &ServiceAccountName,
        token: &SecretString,
    ) -> Renewal {
        let address = TargetAddress::of(connection, entry);
        match request_token(address, token, account, self.lifetime_seconds).await {
            Ok(new) => {
                if !cell.in_use_is(token) {
                    // `token` changed during the TokenRequest: this new token is stale.
                    return Renewal::NotDue;
                }
                if !self.store_renewed(entry, &new.token).await {
                    return Renewal::Failed;
                }
                self.renewal_worked(&entry.name);
                // Under one lock: the watch may already have handed the cell the new token.
                cell.renewed_from(token, new.token);
                Renewal::Renewed
            }
            Err(error) => {
                self.warn_once(
                    &entry.name,
                    format!(
                        "cannot renew the token of cluster \"{}\": {}",
                        entry.name,
                        error.message()
                    ),
                );
                match error {
                    TargetError::Api(error) if error.code == ErrorCode::Unauthorized => {
                        Renewal::Refused
                    }
                    _ => Renewal::Failed,
                }
            }
        }
    }

    /// Writes `token` to the entry's `renewed-token`. True once the Secret holds it; a 404
    /// (the entry is gone) is false and not logged.
    async fn store_renewed(&self, entry: &RegistryEntry, token: &SecretString) -> bool {
        let name = secret_name(&entry.name);
        let patch = RenewedTokenPatch(token);
        let written = bounded(async {
            self.secrets
                .patch(&name, &PatchParams::default(), &Patch::Merge(&patch))
                .await
                .map(|_| ())
                .map_err(IpcError::from)
        })
        .await;
        match written {
            Ok(()) => true,
            Err(error) => {
                if error.code != ErrorCode::NotFound {
                    self.warn_once(
                        &entry.name,
                        format!(
                            "cannot store the renewed token of cluster \"{}\": {}",
                            entry.name, error.message
                        ),
                    );
                }
                false
            }
        }
    }

    /// Logs `line` unless it is the renewal line logged last for cluster `name`.
    fn warn_once(&self, name: &str, line: String) {
        let mut logged = self
            .renewal_logs
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if logged.get(name) != Some(&line) {
            tracing::warn!("{line}");
            logged.insert(name.to_string(), line);
        }
    }

    /// A renewal of `name` worked: its next failure is logged again.
    fn renewal_worked(&self, name: &str) {
        self.renewal_logs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(name);
    }

    /// The status after a 401 on `sent` (spec 5.11): a refused renewed token falls back to
    /// `token` once and renews from it; anything else is `unauthorized`. When the cell no
    /// longer uses `sent` (another replica's renewed token came meanwhile), nothing is
    /// rejected and the next check asks again.
    async fn after_unauthorized(
        &self,
        entry: &RegistryEntry,
        connection: &ClusterConnection,
        sent: Option<TokenInUse>,
        message: &str,
        expires: Option<String>,
    ) -> EntryStatus {
        let refused = EntryStatus::new(EntryState::Unauthorized, message, expires);
        let (Some(sent), Some(cell)) = (sent, self.source.cell(&entry.name)) else {
            return refused;
        };
        if sent.source != TokenSource::Renewed || !cell.in_use_is(&sent.token) {
            return refused;
        }
        let Some(original) = cell.original() else {
            return refused;
        };
        let fallback: Arc<dyn TokenProvider> = Arc::new(StaticToken::new(original.expose()));
        if review(TargetAddress::of(connection, entry), fallback)
            .await
            .is_err()
        {
            return refused;
        }
        cell.reject(&sent.token);
        if let Some(account) = token_claims(original.expose()).and_then(|claims| claims.account) {
            self.renew_with(entry, connection, &cell, &account, &original)
                .await;
        }
        EntryStatus::new(EntryState::Ready, "", self.token_expires(entry))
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
        // The token the review sends, read before it: a 401 is about this one.
        let sent = self.source.cell(&entry.name).and_then(|cell| cell.in_use());
        match review(address, Arc::clone(&connection.token)).await {
            Ok(()) => EntryStatus::new(EntryState::Ready, "", expires),
            Err(TargetError::Api(error)) if error.code == ErrorCode::Unauthorized => {
                self.after_unauthorized(entry, connection, sent, &error.message, expires)
                    .await
            }
            Err(TargetError::Api(error)) if error.code == ErrorCode::Unreachable => {
                EntryStatus::new(EntryState::Unreachable, &error.message, expires)
            }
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

    /// The one late job (decision 8): renewals and status checks by the server's clock, the
    /// renewal first when both are due. Reads the clock every `tick`; never returns, the
    /// server aborts it.
    pub async fn run(self, parts: LateParts, tick: Duration) {
        let mut renewed_at = None;
        let mut checked_at = None;
        loop {
            let now = parts.clock.now();
            if due(renewed_at, now, RENEWAL_EVERY_SECONDS) {
                renewed_at = Some(now);
                self.renew_all(&parts).await;
            }
            if due(checked_at, now, STATUS_EVERY_SECONDS) {
                checked_at = Some(now);
                self.check_all(&parts).await;
            }
            tokio::time::sleep(tick).await;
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

    #[test]
    fn a_pass_is_due_first_then_after_its_period_and_after_the_clock_went_back() {
        let start = DateTime::from_timestamp(1_796_979_600, 0).expect("start");
        assert!(due(None, start, 60));
        assert!(!due(
            Some(start),
            start + chrono::TimeDelta::seconds(59),
            60
        ));
        assert!(due(Some(start), start + chrono::TimeDelta::seconds(60), 60));
        assert!(due(Some(start), start - chrono::TimeDelta::seconds(1), 60));
    }

    #[tokio::test]
    async fn a_job_that_panics_is_caught_and_the_next_one_runs() {
        bounded_job("alpha", async { panic!("a test panic") }).await;
        let mut ran = false;
        bounded_job("beta", async { ran = true }).await;
        assert!(ran, "the pass goes on after a panic");
    }
}
