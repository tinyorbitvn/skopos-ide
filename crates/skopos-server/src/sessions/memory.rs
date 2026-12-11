//! Session records in memory.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

use chrono::{DateTime, TimeDelta, Utc};
use futures::future::BoxFuture;
use tokio::sync::broadcast;

use super::store::{SessionStore, StoreError};
use super::{SessionHash, SessionRecord};

pub struct MemorySessionStore {
    records: Mutex<HashMap<SessionHash, SessionRecord>>,
    removed: broadcast::Sender<SessionRecord>,
}

fn lock(
    records: &Mutex<HashMap<SessionHash, SessionRecord>>,
) -> MutexGuard<'_, HashMap<SessionHash, SessionRecord>> {
    records.lock().unwrap_or_else(PoisonError::into_inner)
}

impl MemorySessionStore {
    pub fn new() -> Self {
        let (removed, _) = broadcast::channel(64);
        Self {
            records: Mutex::new(HashMap::new()),
            removed,
        }
    }

    /// Removes a record the way an administrator or another replica would. Returns whether it
    /// existed.
    pub fn remove_externally(&self, hash: &SessionHash) -> bool {
        let removed = lock(&self.records).remove(hash);
        match removed {
            Some(record) => {
                let _ = self.removed.send(record);
                true
            }
            None => false,
        }
    }
}

impl Default for MemorySessionStore {
    fn default() -> Self {
        Self::new()
    }
}

impl SessionStore for MemorySessionStore {
    fn insert(&self, record: SessionRecord) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            lock(&self.records).insert(record.hash.clone(), record);
            Ok(())
        })
    }

    fn get(&self, hash: SessionHash) -> BoxFuture<'_, Result<Option<SessionRecord>, StoreError>> {
        Box::pin(async move { Ok(lock(&self.records).get(&hash).cloned()) })
    }

    fn update(&self, record: SessionRecord) -> BoxFuture<'_, Result<bool, StoreError>> {
        Box::pin(async move {
            let mut records = lock(&self.records);
            match records.get_mut(&record.hash) {
                Some(slot) => {
                    *slot = record;
                    Ok(true)
                }
                None => Ok(false),
            }
        })
    }

    fn record_activity(
        &self,
        hash: SessionHash,
        at: DateTime<Utc>,
        min_gap: TimeDelta,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        Box::pin(async move {
            let mut records = lock(&self.records);
            match records.get_mut(&hash) {
                Some(record) if at.signed_duration_since(record.last_active_at) >= min_gap => {
                    record.last_active_at = at;
                    Ok(true)
                }
                _ => Ok(false),
            }
        })
    }

    fn remove(
        &self,
        hash: SessionHash,
    ) -> BoxFuture<'_, Result<Option<SessionRecord>, StoreError>> {
        Box::pin(async move { Ok(lock(&self.records).remove(&hash)) })
    }

    fn list(&self) -> BoxFuture<'_, Result<Vec<SessionRecord>, StoreError>> {
        Box::pin(async move { Ok(lock(&self.records).values().cloned().collect()) })
    }

    fn removed_elsewhere(&self) -> broadcast::Receiver<SessionRecord> {
        self.removed.subscribe()
    }
}
