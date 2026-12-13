//! The registry in memory: tests, and every run until package F1 adds the Secret store.

use std::collections::BTreeMap;
use std::sync::Arc;

use tokio::sync::watch;

use super::{ClusterStore, EntryFiles, RegistryFiles};

pub struct MemoryClusterStore {
    files: watch::Sender<RegistryFiles>,
}

impl MemoryClusterStore {
    pub fn new(entries: BTreeMap<String, EntryFiles>) -> Self {
        Self {
            files: watch::Sender::new(Arc::new(entries)),
        }
    }

    /// Adds or replaces one entry.
    pub fn set(&self, name: &str, files: EntryFiles) {
        self.files.send_modify(|current| {
            let mut next = (**current).clone();
            next.insert(name.to_string(), files);
            *current = Arc::new(next);
        });
    }

    pub fn remove(&self, name: &str) {
        self.files.send_modify(|current| {
            let mut next = (**current).clone();
            next.remove(name);
            *current = Arc::new(next);
        });
    }

    pub fn replace_all(&self, entries: BTreeMap<String, EntryFiles>) {
        self.files.send_replace(Arc::new(entries));
    }
}

impl ClusterStore for MemoryClusterStore {
    fn watch(&self) -> watch::Receiver<RegistryFiles> {
        self.files.subscribe()
    }
}
