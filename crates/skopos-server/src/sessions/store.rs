//! Where session records live. The memory store serves one replica; wave 2 adds a Kubernetes
//! Secrets store (spec 5.8) behind the same trait.

use chrono::{DateTime, TimeDelta, Utc};
use futures::future::BoxFuture;
use tokio::sync::broadcast;

use super::{SessionHash, SessionRecord};

#[derive(Debug, Clone, thiserror::Error)]
pub enum StoreError {
    /// The store cannot be reached; the text never holds a record's content.
    #[error("the session store is unavailable: {0}")]
    Unavailable(String),
}

pub trait SessionStore: Send + Sync + 'static {
    fn insert(&self, record: SessionRecord) -> BoxFuture<'_, Result<(), StoreError>>;

    fn get(&self, hash: SessionHash) -> BoxFuture<'_, Result<Option<SessionRecord>, StoreError>>;

    /// Replaces a record that still exists; `false` when it is gone.
    fn update(&self, record: SessionRecord) -> BoxFuture<'_, Result<bool, StoreError>>;

    /// Moves a record's last activity forward to `at` when the stored time is `min_gap` or more
    /// before it, as one step on the stored record (a merge patch of that one field in a store
    /// with I/O). Writes no other field, so it never puts back tokens that a refresh replaced.
    /// `false` when it wrote nothing: the record is gone or its time is recent enough.
    fn record_activity(
        &self,
        hash: SessionHash,
        at: DateTime<Utc>,
        min_gap: TimeDelta,
    ) -> BoxFuture<'_, Result<bool, StoreError>>;

    /// Removes a record and returns it; `None` when it was already gone.
    fn remove(&self, hash: SessionHash)
        -> BoxFuture<'_, Result<Option<SessionRecord>, StoreError>>;

    fn list(&self) -> BoxFuture<'_, Result<Vec<SessionRecord>, StoreError>>;

    /// Records removed by someone else (an administrator, another replica).
    fn removed_elsewhere(&self) -> broadcast::Receiver<SessionRecord>;
}
