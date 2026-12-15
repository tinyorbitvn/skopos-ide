//! The session store in a pod: one Secret per session in the pod's namespace (contracts 8.6,
//! spec 5.5). Every call reads or writes the API server, so all replicas share the records.
//! `watch` reports the records removed elsewhere (spec 5.7): once each, never one this store
//! removed, and after a watch that ended, what a new list no longer holds.

use std::collections::BTreeMap;
use std::future::Future;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use chrono::{DateTime, TimeDelta, Utc};
use futures::future::BoxFuture;
use futures::stream::BoxStream;
use futures::{FutureExt as _, StreamExt as _};
use k8s_openapi::api::core::v1::Secret;
use kube::api::{
    Api, DeleteParams, ListParams, ObjectList, Patch, PatchParams, PostParams, WatchEvent,
    WatchParams,
};
use serde_json::Value;
use tokio::sync::broadcast;

use super::pod_client::{ask, failure_text, within, Failure, Pause, StoreTimings};
use super::record::{
    activity_patch, name_of, new_secret, record_of, record_patch, secret_name, SESSION_SELECTOR,
};
use super::tracker::Tracker;
use crate::readiness::ReadyGate;
use crate::sessions::store::{SessionStore, StoreError};
use crate::sessions::{SessionHash, SessionRecord};

/// Room on `removed_elsewhere` for a report of every session the beta's size holds (spec 5.9:
/// about 50 people, `limits.sessionsPerUser` 10 each), so the list after a long watch outage
/// cannot overflow it.
pub const REMOVED_CAPACITY: usize = 1024;

/// How long past its `timeoutSeconds` a watch may stay open before the loop takes its
/// connection as dead and lists again: the API server ends a watch at that time, and 30
/// seconds cover a slow end.
pub const WATCH_GRACE: Duration = Duration::from_secs(30);

/// How one watch ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WatchEnd {
    /// The stream closed or passed its deadline: the API server's usual end of a watch.
    Ended,
    /// An ERROR event (`410 Gone` when the watch fell behind, or any other) or a failed read.
    Failed,
}

/// What the loop does after one event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WatchStep {
    /// Read the next event.
    Read,
    /// Stop reading this watch; the loop lists again after `pause_after`.
    End(WatchEnd),
}

/// What one watch event does: the tracker takes in a write or a delete, and an ERROR event of
/// any code ends this watch as failed. Nothing here ends the loop. Returns the record to send
/// on `removed_elsewhere`, if any.
fn apply_event(
    tracker: &mut Tracker,
    event: WatchEvent<Secret>,
) -> (WatchStep, Option<SessionRecord>) {
    match event {
        WatchEvent::Added(secret) | WatchEvent::Modified(secret) => {
            if let (Some(name), Some(record)) = (name_of(&secret), readable(&secret)) {
                tracker.seen(name, record);
            }
            (WatchStep::Read, None)
        }
        WatchEvent::Deleted(secret) => {
            let report =
                name_of(&secret).and_then(|name| tracker.deleted(name, record_of(&secret).ok()));
            (WatchStep::Read, report)
        }
        WatchEvent::Error(_) => (WatchStep::End(WatchEnd::Failed), None),
        _ => (WatchStep::Read, None),
    }
}

/// The wait before the next list: the shortest after a watch that ended on its own, one that
/// doubles after each failure in a row (up to `pause_max`), so a server that answers every
/// watch with an error is never asked again at once.
fn pause_after(end: WatchEnd, pause: &mut Pause) -> Duration {
    if end == WatchEnd::Ended {
        pause.reset();
    }
    pause.wait()
}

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

    async fn watch_loop(&self, gate: ReadyGate) {
        let mut pause = Pause::new(&self.timings);
        loop {
            let round = lock(&self.tracker).begin_list();
            let listed = match within(self.timings.call_limit, "list", self.list_all("list")).await
            {
                Ok(listed) => listed,
                Err(failure) => {
                    tracing::warn!("the session watch could not list: {}", failure.text);
                    tokio::time::sleep(pause.wait()).await;
                    continue;
                }
            };
            let version = listed.metadata.resource_version.clone().unwrap_or_default();
            let records = readable_all(&listed.items);
            let gone = lock(&self.tracker).resync(round, records);
            gate.set_ready();
            for record in gone {
                let _ = self.removed.send(record);
            }
            let params = WatchParams::default()
                .labels(SESSION_SELECTOR)
                .timeout(self.timings.watch_seconds);
            let started = within(
                self.timings.call_limit,
                "watch",
                ask("watch", self.api.watch(&params, &version)),
            )
            .await;
            let end = match started {
                Ok(events) => self.follow(events.boxed()).await,
                Err(failure) => {
                    tracing::warn!("the session watch could not start: {}", failure.text);
                    WatchEnd::Failed
                }
            };
            tokio::time::sleep(pause_after(end, &mut pause)).await;
        }
    }

    /// Follows one watch until it ends, fails, sends an error or passes its deadline.
    async fn follow(
        &self,
        mut events: BoxStream<'static, Result<WatchEvent<Secret>, kube::Error>>,
    ) -> WatchEnd {
        let longest = Duration::from_secs(u64::from(self.timings.watch_seconds)) + WATCH_GRACE;
        let deadline = tokio::time::Instant::now() + longest;
        loop {
            let event = match tokio::time::timeout_at(deadline, events.next()).await {
                Ok(Some(Ok(event))) => event,
                Ok(Some(Err(error))) => {
                    tracing::warn!("the session watch ended: {}", failure_text("watch", &error));
                    return WatchEnd::Failed;
                }
                Ok(None) | Err(_) => return WatchEnd::Ended,
            };
            let (step, report) = apply_event(&mut lock(&self.tracker), event);
            if let Some(record) = report {
                let _ = self.removed.send(record);
            }
            if let WatchStep::End(end) = step {
                return end;
            }
        }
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

    /// The watch of the store's Secrets. It sends on `removed_elsewhere` each record deleted
    /// by someone else, once; after a watch that ended, failed or fell behind it lists again
    /// and sends what went missing. `gate` turns ready after the first list. Runs until it is
    /// aborted (`BackgroundTasks::spawn` in production).
    pub fn watch(&self, gate: ReadyGate) -> BoxFuture<'static, ()> {
        let shared = Arc::clone(&self.shared);
        async move { shared.watch_loop(gate).await }.boxed()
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

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use chrono::{DateTime, Utc};
    use serde_json::json;

    use super::*;
    use crate::secret::SecretString;

    fn record() -> SessionRecord {
        let hash: SessionHash =
            serde_json::from_value(json!(format!("{:064x}", 7))).expect("a hash");
        let at = DateTime::<Utc>::from_timestamp(1_796_979_600, 0).expect("a time");
        SessionRecord {
            hash,
            issuer: "https://issuer.test".to_string(),
            subject: "subject-7".to_string(),
            user_name: "user-7".to_string(),
            groups: Vec::new(),
            admin: false,
            sid: None,
            refresh_token: None,
            id_token: SecretString::new("id-token-secret"),
            created_at: at,
            last_active_at: at,
            ends_at: at,
            access_expires_at: at,
            refresh_at: None,
            refresh_failures: 0,
        }
    }

    /// An ERROR event as an API server sends it; parsed, so the test does not name the type
    /// that `kube` keeps its payload in.
    fn error_event(code: u16, reason: &str) -> WatchEvent<Secret> {
        serde_json::from_value(json!({
            "type": "ERROR",
            "object": {
                "kind": "Status",
                "apiVersion": "v1",
                "metadata": {},
                "status": "Failure",
                "message": "the watch ended",
                "reason": reason,
                "code": code,
            },
        }))
        .expect("an ERROR event")
    }

    #[test]
    fn an_error_event_of_any_code_ends_the_watch_as_failed() {
        for (code, reason) in [
            (410, "Expired"),
            (410, "Gone"),
            (500, "InternalError"),
            (403, "Forbidden"),
        ] {
            let mut tracker = Tracker::new();
            assert_eq!(
                apply_event(&mut tracker, error_event(code, reason)),
                (WatchStep::End(WatchEnd::Failed), None),
                "{code} {reason}"
            );
        }
    }

    #[test]
    fn a_deleted_event_reports_the_record_and_keeps_reading() {
        let mut tracker = Tracker::new();
        let record = record();
        let secret = new_secret(&record).expect("a Secret");
        assert_eq!(
            apply_event(&mut tracker, WatchEvent::Added(secret.clone())),
            (WatchStep::Read, None)
        );
        assert_eq!(
            apply_event(&mut tracker, WatchEvent::Deleted(secret)),
            (WatchStep::Read, Some(record))
        );
    }

    #[test]
    fn a_failed_watch_waits_longer_each_time_and_an_ended_one_the_shortest() {
        let timings = StoreTimings {
            call_limit: Duration::from_secs(5),
            pause_min: Duration::from_millis(100),
            pause_max: Duration::from_secs(1),
            watch_seconds: 290,
        };
        let mut pause = Pause::new(&timings);
        let ms = Duration::from_millis;
        assert_eq!(pause_after(WatchEnd::Failed, &mut pause), ms(100));
        assert_eq!(pause_after(WatchEnd::Failed, &mut pause), ms(200));
        assert_eq!(pause_after(WatchEnd::Failed, &mut pause), ms(400));
        assert_eq!(pause_after(WatchEnd::Ended, &mut pause), ms(100));
        assert_eq!(pause_after(WatchEnd::Failed, &mut pause), ms(200));
    }
}
