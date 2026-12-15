//! The session store in a pod: one Secret per session in the pod's namespace (contracts 8.6,
//! spec 5.5). Every call reads or writes the API server, so all replicas share the records.

use std::collections::BTreeMap;
use std::future::Future;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use chrono::{DateTime, TimeDelta, Utc};
use futures::future::BoxFuture;
use k8s_openapi::api::core::v1::Secret;
use kube::api::{Api, DeleteParams, ListParams, ObjectList, Patch, PatchParams, PostParams};
use serde_json::Value;
use tokio::sync::broadcast;

use super::pod_client::{ask, within, Failure, StoreTimings};
use super::record::{
    activity_patch, name_of, new_secret, record_of, record_patch, secret_name, SESSION_SELECTOR,
};
use super::tracker::Tracker;
use crate::sessions::store::{SessionStore, StoreError};
use crate::sessions::{SessionHash, SessionRecord};

/// Room on `removed_elsewhere` for a report of every session the beta's size holds (spec 5.9:
/// about 50 people, `limits.sessionsPerUser` 10 each), so the list after a long watch outage
/// cannot overflow it.
pub const REMOVED_CAPACITY: usize = 1024;

pub struct SecretSessionStore {
    shared: Arc<Shared>,
}

/// What the store's calls and its watch share.
struct Shared {
    api: Api<Secret>,
    timings: StoreTimings,
    tracker: Mutex<Tracker>,
    removed: broadcast::Sender<SessionRecord>,
}

fn lock(tracker: &Mutex<Tracker>) -> MutexGuard<'_, Tracker> {
    tracker.lock().unwrap_or_else(PoisonError::into_inner)
}

fn unavailable(failure: Failure) -> StoreError {
    StoreError::Unavailable(failure.text)
}

/// The record of a Secret, or `None` with one line that says why and names nothing of it.
fn readable(secret: &Secret) -> Option<SessionRecord> {
    match record_of(secret) {
        Ok(record) => Some(record),
        Err(why) => {
            tracing::warn!("a session Secret is left out: {}", why.as_str());
            None
        }
    }
}

/// The readable records of a list, by Secret name.
fn readable_all(secrets: &[Secret]) -> BTreeMap<String, SessionRecord> {
    secrets
        .iter()
        .filter_map(|secret| Some((name_of(secret)?.to_string(), readable(secret)?)))
        .collect()
}

/// Ends this store's delete in the tracker however `remove` ends, its future dropped
/// included, and sends a delete from elsewhere held meanwhile when this one did not happen.
struct DeleteGuard<'a> {
    shared: &'a Shared,
    name: String,
    deleted: bool,
}

impl<'a> DeleteGuard<'a> {
    fn new(shared: &'a Shared, name: &str) -> DeleteGuard<'a> {
        lock(&shared.tracker).begin_delete(name);
        DeleteGuard {
            shared,
            name: name.to_string(),
            deleted: false,
        }
    }
}

impl Drop for DeleteGuard<'_> {
    fn drop(&mut self) {
        let held = lock(&self.shared.tracker).finish_delete(&self.name, self.deleted);
        if let Some(record) = held {
            let _ = self.shared.removed.send(record);
        }
    }
}

impl Shared {
    /// `body` within the call limit, its failure as `StoreError::Unavailable`.
    async fn limited<T>(
        &self,
        operation: &str,
        body: impl Future<Output = Result<T, Failure>>,
    ) -> Result<T, StoreError> {
        within(self.timings.call_limit, operation, body)
            .await
            .map_err(unavailable)
    }

    async fn read(&self, operation: &str, name: &str) -> Result<Option<Secret>, Failure> {
        ask(operation, self.api.get_opt(name)).await
    }

    /// A merge patch of one Secret; `None` when it is gone, because a patch never creates.
    async fn merge(
        &self,
        operation: &str,
        name: &str,
        patch: &Value,
    ) -> Result<Option<Secret>, Failure> {
        let params = PatchParams::default();
        match ask(
            operation,
            self.api.patch(name, &params, &Patch::Merge(patch)),
        )
        .await
        {
            Ok(secret) => Ok(Some(secret)),
            Err(failure) if failure.is(404) => Ok(None),
            Err(failure) => Err(failure),
        }
    }

    /// The activity patch when the stored activity is `min_gap` old or more; `None` when it
    /// is not, or when the Secret is gone.
    async fn activity(
        &self,
        name: &str,
        at: DateTime<Utc>,
        min_gap: TimeDelta,
    ) -> Result<Option<Secret>, Failure> {
        let Some(secret) = self.read("record activity", name).await? else {
            return Ok(None);
        };
        let Some(stored) = readable(&secret) else {
            return Ok(None);
        };
        if at.signed_duration_since(stored.last_active_at) < min_gap {
            return Ok(None);
        }
        let patch = activity_patch(at);
        self.merge("record activity", name, &patch).await
    }

    /// Reads the Secret, then deletes it: `None` when it was already gone (no DELETE then),
    /// else the record of the read (`None` inside when it cannot be read). The DELETE's answer
    /// is not read: for a Secret a real API server answers a `Status`.
    async fn delete(&self, name: &str) -> Result<Option<Option<SessionRecord>>, Failure> {
        let Some(secret) = self.read("remove", name).await? else {
            return Ok(None);
        };
        let params = DeleteParams::default();
        match ask("remove", self.api.delete(name, &params)).await {
            Ok(_) => Ok(Some(readable(&secret))),
            Err(failure) if failure.is(404) => Ok(None),
            Err(failure) => Err(failure),
        }
    }

    async fn list_all(&self, operation: &str) -> Result<ObjectList<Secret>, Failure> {
        let params = ListParams::default().labels(SESSION_SELECTOR);
        ask(operation, self.api.list(&params)).await
    }
}

impl SecretSessionStore {
    pub fn new(client: kube::Client, namespace: &str, timings: StoreTimings) -> SecretSessionStore {
        let (removed, _) = broadcast::channel(REMOVED_CAPACITY);
        SecretSessionStore {
            shared: Arc::new(Shared {
                api: Api::namespaced(client, namespace),
                timings,
                tracker: Mutex::new(Tracker::new()),
                removed,
            }),
        }
    }

    async fn insert_record(&self, record: SessionRecord) -> Result<(), StoreError> {
        let shared = &self.shared;
        let (Some(name), Some(secret)) = (secret_name(&record.hash), new_secret(&record)) else {
            return Err(StoreError::Unavailable(
                "insert failed: the record cannot be written".to_string(),
            ));
        };
        let params = PostParams::default();
        shared
            .limited("insert", ask("insert", shared.api.create(&params, &secret)))
            .await?;
        lock(&shared.tracker).seen(&name, record);
        Ok(())
    }

    async fn get_record(&self, hash: SessionHash) -> Result<Option<SessionRecord>, StoreError> {
        let Some(name) = secret_name(&hash) else {
            return Ok(None);
        };
        let shared = &self.shared;
        let secret = shared.limited("get", shared.read("get", &name)).await?;
        Ok(secret.as_ref().and_then(readable))
    }

    async fn update_record(&self, record: SessionRecord) -> Result<bool, StoreError> {
        let shared = &self.shared;
        let Some(name) = secret_name(&record.hash) else {
            return Ok(false);
        };
        let Some(patch) = record_patch(&record) else {
            return Err(StoreError::Unavailable(
                "update failed: the record cannot be written".to_string(),
            ));
        };
        let saved = shared
            .limited("update", shared.merge("update", &name, &patch))
            .await?;
        let Some(secret) = saved else {
            return Ok(false);
        };
        if let Some(stored) = readable(&secret) {
            lock(&shared.tracker).seen(&name, stored);
        }
        Ok(true)
    }

    async fn write_activity(
        &self,
        hash: SessionHash,
        at: DateTime<Utc>,
        min_gap: TimeDelta,
    ) -> Result<bool, StoreError> {
        let shared = &self.shared;
        let Some(name) = secret_name(&hash) else {
            return Ok(false);
        };
        let written = shared
            .limited("record activity", shared.activity(&name, at, min_gap))
            .await?;
        let Some(secret) = written else {
            return Ok(false);
        };
        if let Some(stored) = readable(&secret) {
            lock(&shared.tracker).seen(&name, stored);
        }
        Ok(true)
    }

    async fn remove_record(&self, hash: SessionHash) -> Result<Option<SessionRecord>, StoreError> {
        let shared = &self.shared;
        let Some(name) = secret_name(&hash) else {
            return Ok(None);
        };
        let mut guard = DeleteGuard::new(shared, &name);
        let Some(deleted) = shared.limited("remove", shared.delete(&name)).await? else {
            return Ok(None);
        };
        let removed = deleted.or_else(|| lock(&shared.tracker).known(&name));
        guard.deleted = true;
        Ok(removed)
    }

    async fn list_records(&self) -> Result<Vec<SessionRecord>, StoreError> {
        let shared = &self.shared;
        let listed = shared.limited("list", shared.list_all("list")).await?;
        Ok(readable_all(&listed.items).into_values().collect())
    }
}

impl SessionStore for SecretSessionStore {
    fn insert(&self, record: SessionRecord) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(self.insert_record(record))
    }

    fn get(&self, hash: SessionHash) -> BoxFuture<'_, Result<Option<SessionRecord>, StoreError>> {
        Box::pin(self.get_record(hash))
    }

    fn update(&self, record: SessionRecord) -> BoxFuture<'_, Result<bool, StoreError>> {
        Box::pin(self.update_record(record))
    }

    fn record_activity(
        &self,
        hash: SessionHash,
        at: DateTime<Utc>,
        min_gap: TimeDelta,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        Box::pin(self.write_activity(hash, at, min_gap))
    }

    fn remove(
        &self,
        hash: SessionHash,
    ) -> BoxFuture<'_, Result<Option<SessionRecord>, StoreError>> {
        Box::pin(self.remove_record(hash))
    }

    fn list(&self) -> BoxFuture<'_, Result<Vec<SessionRecord>, StoreError>> {
        Box::pin(self.list_records())
    }

    fn removed_elsewhere(&self) -> broadcast::Receiver<SessionRecord> {
        self.shared.removed.subscribe()
    }
}
